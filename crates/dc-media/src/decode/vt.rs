//! H.264 and HEVC decoding on macOS via Apple's VideoToolbox (`native/decode.m`).
//!
//! Callers pass Annex B access units (matching `h264::nals`, `dc-voice`, and `app/src/video_container.rs`) with
//! parameter sets in-band on keyframes (and optionally in `VodConfig::extra_data`). This module extracts VPS/SPS/PPS,
//! converts slice/SEI NAL units to 4-byte length-prefixed AVCC/HVCC payloads, and manages session creation,
//! reconfiguration, `kVTInvalidSessionErr` recovery, and hardware-to-software fallback for HEVC.
#![allow(unsafe_code)]

use super::{Backend, MAX_PICTURE_PIXELS, VideoCodec, VodConfig};
use crate::{Error, Layout, Picture, Result, h264, hevc};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::OnceLock;

const CODEC_H264: i32 = 1;
const CODEC_HEVC: i32 = 2;

const HW_REQUIRE: i32 = 0;
const HW_ENABLE: i32 = 1;
const HW_DISABLE: i32 = 2;

/// `kVTInvalidSessionErr` from VideoToolbox (`VTErrors.h`), raised after sleep/wake or GPU reset.
const K_VT_INVALID_SESSION_ERR: i32 = -12903;

/// Synthetic monotonic spacing (100 ns units, nominal 30 fps) for live access units.
const LIVE_TICKS_PER_PICTURE: i64 = 333_333;

const H264_NAL_AUD: u8 = 9;
const H264_NAL_FILLER: u8 = 12;
const HEVC_NAL_FILLER: u8 = 38;

#[repr(C)]
struct RawFrame {
    data: *mut u8,
    len: usize,
    width: u32,
    height: u32,
    pts_100ns: i64,
}

impl RawFrame {
    const fn empty() -> Self {
        Self {
            data: std::ptr::null_mut(),
            len: 0,
            width: 0,
            height: 0,
            pts_100ns: 0,
        }
    }
}

struct OwnedRawFrame(RawFrame);

impl Drop for OwnedRawFrame {
    fn drop(&mut self) {
        if !self.0.data.is_null() {
            // SAFETY: `self.0.data` was allocated by `malloc` in `native/decode.m` and is freed once here.
            unsafe { gc_vtdec_free_frame(self.0.data) };
            self.0.data = std::ptr::null_mut();
        }
    }
}

unsafe extern "C" {
    fn gc_vtdec_hw_supported(codec: i32) -> bool;
    fn gc_vtdec_create(
        codec: i32,
        hw_mode: i32,
        low_latency: bool,
        convert_full_to_video: bool,
    ) -> *mut c_void;
    fn gc_vtdec_configure(
        handle: *mut c_void,
        ps_ptrs: *const *const u8,
        ps_sizes: *const usize,
        ps_count: usize,
        want_full_range: bool,
        using_hw_out: *mut bool,
        recreated_out: *mut bool,
    ) -> i32;
    fn gc_vtdec_decode(
        handle: *mut c_void,
        data: *const u8,
        len: usize,
        pts_100ns: i64,
        is_keyframe: bool,
    ) -> i32;
    fn gc_vtdec_finish(handle: *mut c_void) -> i32;
    fn gc_vtdec_pop_frame(handle: *mut c_void, out: *mut RawFrame) -> bool;
    fn gc_vtdec_free_frame(data: *mut u8);
    fn gc_vtdec_take_error(handle: *mut c_void, overflow_out: *mut bool) -> i32;
    fn gc_vtdec_flush(handle: *mut c_void);
    fn gc_vtdec_destroy(handle: *mut c_void);
}

fn codec_id(codec: VideoCodec) -> Option<i32> {
    match codec {
        VideoCodec::H264 => Some(CODEC_H264),
        VideoCodec::Hevc => Some(CODEC_HEVC),
        VideoCodec::Vp8 | VideoCodec::Vp9 | VideoCodec::Av1 => None,
    }
}

/// Probes whether macOS reports hardware-accelerated VideoToolbox decode for `codec`.
pub(super) fn probe_decoder(codec: VideoCodec) -> bool {
    let slot = match codec {
        VideoCodec::H264 => {
            static H264: OnceLock<bool> = OnceLock::new();
            &H264
        }
        VideoCodec::Hevc => {
            static HEVC: OnceLock<bool> = OnceLock::new();
            &HEVC
        }
        VideoCodec::Vp8 | VideoCodec::Vp9 | VideoCodec::Av1 => return false,
    };
    *slot.get_or_init(|| {
        let Some(id) = codec_id(codec) else {
            return false;
        };
        // SAFETY: `VTIsHardwareDecodeSupported` is a stateless system capability query.
        let found = unsafe { gc_vtdec_hw_supported(id) };
        tracing::debug!(codec = codec.label(), found, "probed VideoToolbox decoder");
        found
    })
}

/// Cached parameter sets extracted from `extra_data` or in-band Annex B keyframes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ParameterSets {
    vps: Vec<Vec<u8>>,
    sps: Vec<Vec<u8>>,
    pps: Vec<Vec<u8>>,
}

impl ParameterSets {
    fn ready(&self, codec: VideoCodec) -> bool {
        match codec {
            VideoCodec::H264 => !self.sps.is_empty() && !self.pps.is_empty(),
            VideoCodec::Hevc => {
                !self.vps.is_empty() && !self.sps.is_empty() && !self.pps.is_empty()
            }
            _ => false,
        }
    }

    fn update_from(&mut self, parsed: &ParsedAccessUnit) -> bool {
        let mut changed = false;
        if !parsed.vps.is_empty() && parsed.vps != self.vps {
            self.vps.clone_from(&parsed.vps);
            changed = true;
        }
        if !parsed.sps.is_empty() && parsed.sps != self.sps {
            self.sps.clone_from(&parsed.sps);
            changed = true;
        }
        if !parsed.pps.is_empty() && parsed.pps != self.pps {
            self.pps.clone_from(&parsed.pps);
            changed = true;
        }
        changed
    }

    fn full_range(&self, codec: VideoCodec) -> bool {
        let Some(sps) = self.sps.first() else {
            return false;
        };
        let signal = match codec {
            VideoCodec::H264 => h264::video_signal(sps),
            VideoCodec::Hevc => hevc::video_signal(sps),
            _ => None,
        };
        signal.is_some_and(|s| s.full_range)
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ParsedAccessUnit {
    avcc: Vec<u8>,
    vps: Vec<Vec<u8>>,
    sps: Vec<Vec<u8>>,
    pps: Vec<Vec<u8>>,
    has_vcl: bool,
}

/// Splits an Annex B buffer, separates parameter sets, drops AUD/filler units, and packs remaining NAL units with
/// 4-byte big-endian length prefixes suitable for VideoToolbox.
fn parse_annex_b(codec: VideoCodec, data: &[u8]) -> Result<ParsedAccessUnit> {
    let mut out = ParsedAccessUnit {
        avcc: Vec::with_capacity(data.len().saturating_add(16)),
        ..ParsedAccessUnit::default()
    };
    for nal in h264::nals(data) {
        match codec {
            VideoCodec::H264 => match nal[0] & 31 {
                h264::NAL_SPS => {
                    out.sps.push(nal.to_vec());
                    continue;
                }
                h264::NAL_PPS => {
                    out.pps.push(nal.to_vec());
                    continue;
                }
                H264_NAL_AUD | H264_NAL_FILLER => continue,
                1..=5 => out.has_vcl = true,
                _ => {}
            },
            VideoCodec::Hevc => {
                let Some(ty) = hevc::nal_type(nal) else {
                    continue;
                };
                match ty {
                    hevc::NAL_VPS => {
                        out.vps.push(nal.to_vec());
                        continue;
                    }
                    hevc::NAL_SPS => {
                        out.sps.push(nal.to_vec());
                        continue;
                    }
                    hevc::NAL_PPS => {
                        out.pps.push(nal.to_vec());
                        continue;
                    }
                    hevc::NAL_AUD | HEVC_NAL_FILLER => continue,
                    0..=31 => out.has_vcl = true,
                    _ => {}
                }
            }
            _ => return Err(Error::Unsupported("this codec through VideoToolbox")),
        }
        let len = u32::try_from(nal.len())
            .map_err(|_| Error::failed("NAL unit exceeds 4-byte length prefix"))?;
        out.avcc.extend_from_slice(&len.to_be_bytes());
        out.avcc.extend_from_slice(nal);
    }
    Ok(out)
}

pub(super) struct VtDecoder {
    native: NonNull<c_void>,
    codec: VideoCodec,
    hw_mode: i32,
    low_latency: bool,
    session_open: bool,
    active_full_range: bool,
    using_hw: bool,
    produced_frame: bool,
    params: ParameterSets,
    live_pts: i64,
}

impl Drop for VtDecoder {
    fn drop(&mut self) {
        // SAFETY: `self.native` is uniquely owned; `gc_vtdec_destroy` waits for callbacks and invalidates the session.
        unsafe { gc_vtdec_destroy(self.native.as_ptr()) };
    }
}

impl VtDecoder {
    /// Opens a hardware-only VideoToolbox decoder (used by `VodDecoder::hardware`).
    pub(super) fn open(config: &VodConfig) -> Result<Self> {
        if !probe_decoder(config.codec) {
            return Err(Error::unavailable(format!(
                "VideoToolbox {} hardware decoder unavailable",
                config.codec.label()
            )));
        }
        Self::open_mode(config, HW_REQUIRE, false)
    }

    /// Opens a VideoToolbox VOD decoder matching `gst::GstDecoder::open_with_hardware`.
    ///
    /// H.264 requires hardware acceleration (so `prefer_hardware = false` or missing HW falls back to `openh264`).
    /// HEVC prefers hardware when `prefer_hardware` is `true` and falls back to VideoToolbox's software decoder.
    pub(super) fn open_with_hardware(config: &VodConfig, prefer_hardware: bool) -> Result<Self> {
        match config.codec {
            VideoCodec::H264 => {
                if !prefer_hardware || !probe_decoder(VideoCodec::H264) {
                    return Err(Error::unavailable(
                        "VideoToolbox H.264 hardware decoder unavailable",
                    ));
                }
                Self::open_mode(config, HW_REQUIRE, false)
            }
            VideoCodec::Hevc => {
                let mode = if prefer_hardware {
                    HW_ENABLE
                } else {
                    HW_DISABLE
                };
                Self::open_mode(config, mode, false)
            }
            VideoCodec::Vp8 | VideoCodec::Vp9 | VideoCodec::Av1 => {
                Err(Error::Unsupported("this codec through VideoToolbox"))
            }
        }
    }

    /// Opens a low-latency live VideoToolbox decoder for H.264 or HEVC calls/streams.
    pub(super) fn open_live(config: &VodConfig, prefer_hardware: bool) -> Result<Self> {
        match config.codec {
            VideoCodec::H264 => {
                if !prefer_hardware || !probe_decoder(VideoCodec::H264) {
                    return Err(Error::unavailable(
                        "VideoToolbox H.264 hardware decoder unavailable",
                    ));
                }
                Self::open_mode(config, HW_REQUIRE, true)
            }
            VideoCodec::Hevc => {
                if prefer_hardware && !probe_decoder(VideoCodec::Hevc) {
                    return Err(Error::unavailable(
                        "VideoToolbox HEVC hardware decoder unavailable",
                    ));
                }
                let mode = if prefer_hardware {
                    HW_ENABLE
                } else {
                    HW_DISABLE
                };
                Self::open_mode(config, mode, true)
            }
            VideoCodec::Vp8 | VideoCodec::Vp9 | VideoCodec::Av1 => {
                Err(Error::Unsupported("this codec through VideoToolbox"))
            }
        }
    }

    fn open_mode(config: &VodConfig, hw_mode: i32, low_latency: bool) -> Result<Self> {
        let id = codec_id(config.codec)
            .ok_or(Error::Unsupported("this codec through VideoToolbox"))?;
        // SAFETY: allocates a lightweight decoder handle; session creation is deferred until parameter sets arrive.
        let raw = unsafe { gc_vtdec_create(id, hw_mode, low_latency, true) };
        let native = NonNull::new(raw)
            .ok_or_else(|| Error::unavailable("VideoToolbox decoder could not allocate state"))?;
        let mut params = ParameterSets::default();
        if !config.extra_data.is_empty()
            && let Ok(parsed) = parse_annex_b(config.codec, &config.extra_data)
        {
            params.update_from(&parsed);
        }
        let initial_hw = hw_mode == HW_REQUIRE || (hw_mode == HW_ENABLE && probe_decoder(config.codec));
        Ok(Self {
            native,
            codec: config.codec,
            hw_mode,
            low_latency,
            session_open: false,
            active_full_range: false,
            using_hw: initial_hw,
            produced_frame: false,
            params,
            live_pts: 0,
        })
    }

    pub(super) fn backend(&self) -> Backend {
        if self.using_hw {
            Backend::Hardware
        } else {
            Backend::Software
        }
    }

    pub(super) fn backend_name(&self) -> &'static str {
        match (self.codec, self.using_hw) {
            (VideoCodec::H264, true) => "VideoToolbox H.264",
            (VideoCodec::H264, false) => "VideoToolbox H.264 (SW)",
            (VideoCodec::Hevc, true) => "VideoToolbox HEVC",
            (VideoCodec::Hevc, false) => "VideoToolbox HEVC (SW)",
            _ => "VideoToolbox",
        }
    }

    /// Feeds one live Annex B access unit synchronously with zero reordering delay.
    pub(super) fn decode_live(&mut self, access_unit: &[u8]) -> Result<Option<Picture>> {
        let is_keyframe = match self.codec {
            VideoCodec::H264 => h264::is_keyframe(access_unit),
            VideoCodec::Hevc => hevc::is_keyframe(access_unit),
            _ => false,
        };
        let pts = self.live_pts;
        self.live_pts = self.live_pts.wrapping_add(LIVE_TICKS_PER_PICTURE);
        let frames = self.decode_vod(access_unit, pts, is_keyframe)?;
        Ok(frames.into_iter().last().map(|(_, pic)| pic))
    }

    pub(super) fn decode_vod(
        &mut self,
        packet: &[u8],
        pts_100ns: i64,
        is_keyframe: bool,
    ) -> Result<Vec<(i64, Picture)>> {
        let parsed = parse_annex_b(self.codec, packet)?;
        let params_changed = self.params.update_from(&parsed);
        // Live mode preserves signalled full range to match `dc-voice`'s `Colour`; VOD asks for
        // video range because `app/src/video_vod.rs` converts CPU pictures as limited range.
        let want_full_range = self.low_latency && self.params.full_range(self.codec);
        let mut out = Vec::new();
        let need_configure =
            !self.session_open || params_changed || self.active_full_range != want_full_range;
        if need_configure {
            if !self.params.ready(self.codec) {
                if !parsed.has_vcl {
                    return Ok(out);
                }
                return Err(Error::unavailable(format!(
                    "VideoToolbox {} waiting for parameter sets",
                    self.codec.label()
                )));
            }
            if self.session_open && !self.low_latency {
                let _ = self.drain_eos_into(&mut out);
            }
            if let Err(error) = self.configure_session(want_full_range) {
                if self.codec == VideoCodec::Hevc
                    && self.hw_mode != HW_DISABLE
                    && !self.produced_frame
                {
                    tracing::debug!(
                        "VideoToolbox HEVC hardware session failed, retrying software: {error}"
                    );
                    self.recreate_native(HW_DISABLE)?;
                    self.configure_session(want_full_range)?;
                } else {
                    return Err(error);
                }
            }
        }
        if !parsed.has_vcl || parsed.avcc.is_empty() {
            return Ok(out);
        }

        let mut retried_invalid = false;
        let mut retried_sw = false;
        loop {
            // SAFETY: `self.native` is open; `parsed.avcc` is copied by `CMBlockBufferReplaceDataBytes` before return.
            let submit_status = unsafe {
                gc_vtdec_decode(
                    self.native.as_ptr(),
                    parsed.avcc.as_ptr(),
                    parsed.avcc.len(),
                    pts_100ns,
                    is_keyframe,
                )
            };
            if submit_status == K_VT_INVALID_SESSION_ERR {
                let _ = self.flush();
                if is_keyframe && !retried_invalid && self.params.ready(self.codec) {
                    retried_invalid = true;
                    self.configure_session(want_full_range)?;
                    continue;
                }
                return Err(Error::failed(format!(
                    "VideoToolbox {} session invalidated ({submit_status})",
                    self.codec.label()
                )));
            }
            if submit_status != 0 {
                if self.codec == VideoCodec::Hevc
                    && self.using_hw
                    && !self.produced_frame
                    && is_keyframe
                    && !retried_sw
                {
                    retried_sw = true;
                    tracing::debug!(
                        "VideoToolbox HEVC hardware decode failed ({submit_status}), retrying software"
                    );
                    self.recreate_native(HW_DISABLE)?;
                    self.configure_session(want_full_range)?;
                    continue;
                }
                return Err(Error::failed(format!(
                    "VideoToolbox {} decode failed ({submit_status})",
                    self.codec.label()
                )));
            }

            let emitted_before = out.len();
            self.pop_all(&mut out)?;
            let (async_err, overflow) = self.take_error();
            if async_err == K_VT_INVALID_SESSION_ERR {
                let _ = self.flush();
                if is_keyframe
                    && out.len() == emitted_before
                    && !retried_invalid
                    && self.params.ready(self.codec)
                {
                    retried_invalid = true;
                    self.configure_session(want_full_range)?;
                    continue;
                }
                return Err(Error::failed(format!(
                    "VideoToolbox {} session invalidated ({async_err})",
                    self.codec.label()
                )));
            }
            if async_err != 0 {
                if self.codec == VideoCodec::Hevc
                    && self.using_hw
                    && !self.produced_frame
                    && is_keyframe
                    && !retried_sw
                {
                    retried_sw = true;
                    tracing::debug!(
                        "VideoToolbox HEVC hardware output failed ({async_err}), retrying software"
                    );
                    self.recreate_native(HW_DISABLE)?;
                    self.configure_session(want_full_range)?;
                    continue;
                }
                return Err(Error::failed(format!(
                    "VideoToolbox {} decode failed ({async_err})",
                    self.codec.label()
                )));
            }
            if overflow {
                return Err(Error::failed(format!(
                    "VideoToolbox {} output queue overflowed",
                    self.codec.label()
                )));
            }
            break;
        }

        if !out.is_empty() {
            self.produced_frame = true;
        }
        Ok(out)
    }

    pub(super) fn drain_eos(&mut self) -> Result<Vec<(i64, Picture)>> {
        let mut out = Vec::new();
        self.drain_eos_into(&mut out)?;
        Ok(out)
    }

    fn drain_eos_into(&mut self, out: &mut Vec<(i64, Picture)>) -> Result<()> {
        if !self.session_open {
            return Ok(());
        }
        // SAFETY: `self.native` owns an active session; drains delayed and async frames into the native queue.
        let status = unsafe { gc_vtdec_finish(self.native.as_ptr()) };
        self.pop_all(out)?;
        let (async_err, overflow) = self.take_error();
        if !out.is_empty() {
            self.produced_frame = true;
        }
        if status == K_VT_INVALID_SESSION_ERR || async_err == K_VT_INVALID_SESSION_ERR {
            let _ = self.flush();
            return Err(Error::failed(format!(
                "VideoToolbox {} session invalidated during drain",
                self.codec.label()
            )));
        }
        if status != 0 {
            return Err(Error::failed(format!(
                "VideoToolbox {} drain failed ({status})",
                self.codec.label()
            )));
        }
        if async_err != 0 {
            return Err(Error::failed(format!(
                "VideoToolbox {} drain failed ({async_err})",
                self.codec.label()
            )));
        }
        if overflow {
            return Err(Error::failed(format!(
                "VideoToolbox {} output queue overflowed",
                self.codec.label()
            )));
        }
        Ok(())
    }

    /// Drops queued output and tears down the active session so decoding restarts cleanly on the next keyframe.
    pub(super) fn flush(&mut self) -> Result<()> {
        // SAFETY: `gc_vtdec_flush` waits for in-flight callbacks, invalidates the session, and clears queued output.
        unsafe { gc_vtdec_flush(self.native.as_ptr()) };
        self.session_open = false;
        self.active_full_range = false;
        Ok(())
    }

    fn recreate_native(&mut self, hw_mode: i32) -> Result<()> {
        let id = codec_id(self.codec)
            .ok_or(Error::Unsupported("this codec through VideoToolbox"))?;
        // SAFETY: creates a replacement handle before destroying the current one.
        let raw = unsafe { gc_vtdec_create(id, hw_mode, self.low_latency, true) };
        let next = NonNull::new(raw)
            .ok_or_else(|| Error::unavailable("VideoToolbox decoder could not allocate state"))?;
        // SAFETY: old handle is uniquely owned and no longer referenced after replacement.
        unsafe { gc_vtdec_destroy(self.native.as_ptr()) };
        self.native = next;
        self.hw_mode = hw_mode;
        self.session_open = false;
        self.active_full_range = false;
        self.using_hw = false;
        Ok(())
    }

    fn configure_session(&mut self, want_full_range: bool) -> Result<()> {
        let mut ptrs = Vec::new();
        let mut sizes = Vec::new();
        match self.codec {
            VideoCodec::H264 => {
                for set in self.params.sps.iter().chain(&self.params.pps) {
                    ptrs.push(set.as_ptr());
                    sizes.push(set.len());
                }
            }
            VideoCodec::Hevc => {
                for set in self
                    .params
                    .vps
                    .iter()
                    .chain(&self.params.sps)
                    .chain(&self.params.pps)
                {
                    ptrs.push(set.as_ptr());
                    sizes.push(set.len());
                }
            }
            _ => return Err(Error::Unsupported("this codec through VideoToolbox")),
        }
        let mut using_hw = false;
        let mut recreated = false;
        // SAFETY: `self.native` is valid and `ptrs`/`sizes` point into `self.params` for this synchronous call.
        let status = unsafe {
            gc_vtdec_configure(
                self.native.as_ptr(),
                ptrs.as_ptr(),
                sizes.as_ptr(),
                ptrs.len(),
                want_full_range,
                &mut using_hw,
                &mut recreated,
            )
        };
        if status != 0 {
            self.session_open = false;
            self.using_hw = false;
            return Err(Error::unavailable(format!(
                "VideoToolbox {} session failed ({status})",
                self.codec.label()
            )));
        }
        self.session_open = true;
        self.active_full_range = want_full_range;
        self.using_hw = using_hw;
        if recreated {
            tracing::debug!(
                codec = self.codec.label(),
                hardware = using_hw,
                full_range = want_full_range,
                low_latency = self.low_latency,
                "VideoToolbox decoder session opened"
            );
        }
        Ok(())
    }

    fn pop_all(&self, out: &mut Vec<(i64, Picture)>) -> Result<()> {
        loop {
            let mut raw = RawFrame::empty();
            // SAFETY: `self.native` is valid; `gc_vtdec_pop_frame` fills `raw` when returning `true`.
            let got = unsafe { gc_vtdec_pop_frame(self.native.as_ptr(), &mut raw) };
            if !got {
                return Ok(());
            }
            let raw = OwnedRawFrame(raw);
            let expected = Layout::Nv12
                .len(raw.0.width, raw.0.height)
                .ok_or_else(|| Error::failed("VideoToolbox output size overflows"))?;
            if raw.0.data.is_null()
                || raw.0.len != expected
                || (raw.0.width as usize).saturating_mul(raw.0.height as usize) > MAX_PICTURE_PIXELS
            {
                return Err(Error::failed("VideoToolbox returned an invalid NV12 frame"));
            }
            // SAFETY: `raw.0.data` holds `raw.0.len` initialized bytes until `OwnedRawFrame` drops.
            let bytes = unsafe { std::slice::from_raw_parts(raw.0.data, raw.0.len) }.to_vec();
            let picture = Picture::nv12(raw.0.width, raw.0.height, bytes)
                .ok_or_else(|| Error::failed("VideoToolbox NV12 picture validation failed"))?;
            out.push((raw.0.pts_100ns, picture));
        }
    }

    fn take_error(&self) -> (i32, bool) {
        let mut overflow = false;
        // SAFETY: `self.native` is valid and `overflow` is written synchronously.
        let err = unsafe { gc_vtdec_take_error(self.native.as_ptr(), &mut overflow) };
        (err, overflow)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn be_len_bytes(nal: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(4 + nal.len());
        out.extend_from_slice(&(nal.len() as u32).to_be_bytes());
        out.extend_from_slice(nal);
        out
    }

    #[test]
    fn parse_annex_b_h264_extracts_sets_and_prefixes_slices() {
        let sps = [0x67, 0x64, 0x00, 0x1f];
        let pps = [0x68, 0xeb, 0xe3, 0xcb];
        let sei = [0x06, 0x05, 0x01, 0x80];
        let idr = [0x65, 0x88, 0x84, 0x21, 0xa0];
        let mut au = Vec::new();
        au.extend_from_slice(&[0, 0, 0, 1, H264_NAL_AUD, 0xf0]);
        au.extend_from_slice(&[0, 0, 1]);
        au.extend_from_slice(&sps);
        au.extend_from_slice(&[0, 0, 0, 1]);
        au.extend_from_slice(&pps);
        au.extend_from_slice(&[0, 0, 0, 1, H264_NAL_FILLER, 0xff, 0xff]);
        au.extend_from_slice(&[0, 0, 1]);
        au.extend_from_slice(&sei);
        au.extend_from_slice(&[0, 0, 0, 1]);
        au.extend_from_slice(&idr);

        let parsed = parse_annex_b(VideoCodec::H264, &au).unwrap();
        assert!(parsed.has_vcl);
        assert_eq!(parsed.vps, Vec::<Vec<u8>>::new());
        assert_eq!(parsed.sps, vec![sps.to_vec()]);
        assert_eq!(parsed.pps, vec![pps.to_vec()]);

        let mut expected = be_len_bytes(&sei);
        expected.extend(be_len_bytes(&idr));
        assert_eq!(parsed.avcc, expected);

        let mut params = ParameterSets::default();
        assert!(!params.ready(VideoCodec::H264));
        assert!(params.update_from(&parsed));
        assert!(params.ready(VideoCodec::H264));
        assert!(!params.update_from(&parsed));
    }

    #[test]
    fn parse_annex_b_hevc_extracts_vps_sps_pps_and_ignores_short_nals() {
        let vps = [hevc::NAL_VPS << 1, 0x01, 0xaa, 0xbb];
        let sps = [hevc::NAL_SPS << 1, 0x01, 0xcc, 0xdd];
        let pps = [hevc::NAL_PPS << 1, 0x01, 0xee];
        let aud = [hevc::NAL_AUD << 1, 0x01, 0x50];
        let sei = [hevc::NAL_PREFIX_SEI << 1, 0x01, 0x11, 0x22];
        let irap = [hevc::NAL_IDR_W_RADL << 1, 0x01, 0x33, 0x44, 0x55];
        let mut au = Vec::new();
        for nal in [&[0x42u8][..], &aud, &vps, &sps, &pps, &sei, &irap] {
            au.extend_from_slice(&[0, 0, 0, 1]);
            au.extend_from_slice(nal);
        }
        au.extend_from_slice(&[0, 0, 1, HEVC_NAL_FILLER << 1, 0x01, 0xff]);

        let parsed = parse_annex_b(VideoCodec::Hevc, &au).unwrap();
        assert!(parsed.has_vcl);
        assert_eq!(parsed.vps, vec![vps.to_vec()]);
        assert_eq!(parsed.sps, vec![sps.to_vec()]);
        assert_eq!(parsed.pps, vec![pps.to_vec()]);

        let mut expected = be_len_bytes(&sei);
        expected.extend(be_len_bytes(&irap));
        assert_eq!(parsed.avcc, expected);

        let mut params = ParameterSets::default();
        assert!(!params.ready(VideoCodec::Hevc));
        assert!(params.update_from(&parsed));
        assert!(params.ready(VideoCodec::Hevc));
        assert!(!params.update_from(&parsed));

        let missing_pps = ParameterSets {
            vps: vec![vps.to_vec()],
            sps: vec![sps.to_vec()],
            pps: Vec::new(),
        };
        assert!(!missing_pps.ready(VideoCodec::Hevc));
    }

    #[test]
    fn param_set_only_access_unit_has_no_vcl_payload() {
        let au = [0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1e, 0, 0, 0, 1, 0x68, 0xce, 0x3c, 0x80];
        let parsed = parse_annex_b(VideoCodec::H264, &au).unwrap();
        assert!(!parsed.has_vcl);
        assert!(parsed.avcc.is_empty());
        assert_eq!(parsed.sps.len(), 1);
        assert_eq!(parsed.pps.len(), 1);
    }

    #[test]
    fn fixture_length_prefixed_converts_to_annex_b_and_back() {
        let nal_a = [0x65, 0x88, 0x01, 0x02];
        let nal_b = [0x41, 0x9a, 0x03];
        let mut raw = be_len_bytes(&nal_a);
        raw.extend(be_len_bytes(&nal_b));
        let annex_b = length_prefixed_to_annex_b(&raw, 4).unwrap();
        let parsed = parse_annex_b(VideoCodec::H264, &annex_b).unwrap();
        assert!(parsed.has_vcl);
        assert_eq!(parsed.avcc, raw);
    }

    fn length_prefixed_to_annex_b(raw: &[u8], len_size: usize) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(raw.len() + 16);
        let mut at = 0usize;
        while at < raw.len() {
            if raw.len() - at < len_size {
                return None;
            }
            let mut nlen = 0usize;
            for &b in &raw[at..at + len_size] {
                nlen = (nlen << 8) | usize::from(b);
            }
            at += len_size;
            if nlen == 0 || raw.len() - at < nlen {
                return None;
            }
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(&raw[at..at + nlen]);
            at += nlen;
        }
        Some(out)
    }

    #[cfg(target_os = "macos")]
    fn read_u32_be(bytes: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
    }

    #[cfg(target_os = "macos")]
    fn find_box<'a>(data: &'a [u8], target: &[u8; 4]) -> Option<&'a [u8]> {
        let mut pos = 0usize;
        while pos + 8 <= data.len() {
            let size32 = read_u32_be(data, pos)? as usize;
            let kind: &[u8; 4] = data[pos + 4..pos + 8].try_into().ok()?;
            let (size, hdr) = match size32 {
                1 => {
                    let s64 = u64::from_be_bytes(data.get(pos + 8..pos + 16)?.try_into().ok()?);
                    (usize::try_from(s64).ok()?, 16usize)
                }
                0 => (data.len() - pos, 8usize),
                n => (n, 8usize),
            };
            if size < hdr || pos.checked_add(size)? > data.len() {
                return None;
            }
            let body = &data[pos + hdr..pos + size];
            if kind == target {
                return Some(body);
            }
            if matches!(kind, b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl")
                && let Some(found) = find_box(body, target)
            {
                return Some(found);
            }
            if kind == b"stsd"
                && let Some(entry_size) = read_u32_be(body, 8).map(|n| n as usize)
                && entry_size >= 86
                && let Some(entry_end) = 8usize.checked_add(entry_size)
                && let Some(entry_ext) = body.get(8 + 86..entry_end)
                && let Some(found) = find_box(entry_ext, target)
            {
                return Some(found);
            }
            pos += size;
        }
        None
    }

    #[cfg(target_os = "macos")]
    fn read_mp4_fixture(bytes: &[u8], codec: VideoCodec) -> Vec<(i64, bool, Vec<u8>)> {
        let (param_sets, len_size) = match codec {
            VideoCodec::H264 => {
                let avcc = find_box(bytes, b"avcC").expect("avcC");
                let len_size = usize::from(avcc[4] & 3) + 1;
                let mut sets = Vec::new();
                let mut at = 5usize;
                let sps_count = usize::from(avcc[at] & 0x1f);
                at += 1;
                for _ in 0..sps_count {
                    let n = usize::from(u16::from_be_bytes([avcc[at], avcc[at + 1]]));
                    at += 2;
                    sets.push(avcc[at..at + n].to_vec());
                    at += n;
                }
                let pps_count = usize::from(avcc[at]);
                at += 1;
                for _ in 0..pps_count {
                    let n = usize::from(u16::from_be_bytes([avcc[at], avcc[at + 1]]));
                    at += 2;
                    sets.push(avcc[at..at + n].to_vec());
                    at += n;
                }
                (sets, len_size)
            }
            VideoCodec::Hevc => {
                let hvcc = find_box(bytes, b"hvcC").expect("hvcC");
                let len_size = usize::from(hvcc[21] & 3) + 1;
                let num_arrays = usize::from(hvcc[22]);
                let mut sets = Vec::new();
                let mut at = 23usize;
                for _ in 0..num_arrays {
                    let ty = hvcc[at] & 0x3f;
                    let count = usize::from(u16::from_be_bytes([hvcc[at + 1], hvcc[at + 2]]));
                    at += 3;
                    for _ in 0..count {
                        let n = usize::from(u16::from_be_bytes([hvcc[at], hvcc[at + 1]]));
                        at += 2;
                        if matches!(ty, hevc::NAL_VPS | hevc::NAL_SPS | hevc::NAL_PPS) {
                            sets.push(hvcc[at..at + n].to_vec());
                        }
                        at += n;
                    }
                }
                (sets, len_size)
            }
            _ => unreachable!(),
        };

        let mdhd = find_box(bytes, b"mdhd").expect("mdhd");
        let timescale = read_u32_be(mdhd, if mdhd[0] == 0 { 12 } else { 20 }).expect("timescale");

        let stts = find_box(bytes, b"stts").expect("stts");
        let stts_count = read_u32_be(stts, 4).expect("stts count") as usize;
        let mut deltas = Vec::new();
        for i in 0..stts_count {
            let n = read_u32_be(stts, 8 + i * 8).expect("stts n");
            let d = read_u32_be(stts, 12 + i * 8).expect("stts d");
            deltas.extend(std::iter::repeat_n(i64::from(d), n as usize));
        }

        let ctts = find_box(bytes, b"ctts").expect("ctts");
        let ctts_ver = ctts[0];
        let ctts_count = read_u32_be(ctts, 4).expect("ctts count") as usize;
        let mut ctos = Vec::new();
        for i in 0..ctts_count {
            let n = read_u32_be(ctts, 8 + i * 8).expect("ctts n");
            let raw = read_u32_be(ctts, 12 + i * 8).expect("ctts o");
            let offset = if ctts_ver == 1 {
                i64::from(raw as i32)
            } else {
                i64::from(raw)
            };
            ctos.extend(std::iter::repeat_n(offset, n as usize));
        }

        let stsz = find_box(bytes, b"stsz").expect("stsz");
        let def_size = read_u32_be(stsz, 4).expect("stsz def") as usize;
        let sample_count = read_u32_be(stsz, 8).expect("stsz count") as usize;
        let sizes: Vec<usize> = (0..sample_count)
            .map(|i| {
                if def_size != 0 {
                    def_size
                } else {
                    read_u32_be(stsz, 12 + i * 4).expect("stsz entry") as usize
                }
            })
            .collect();

        let stco = find_box(bytes, b"stco").expect("stco");
        let chunk_offset = read_u32_be(stco, 8).expect("stco chunk 0") as usize;

        let stss = find_box(bytes, b"stss").expect("stss");
        let stss_count = read_u32_be(stss, 4).expect("stss count") as usize;
        let syncs: Vec<usize> = (0..stss_count)
            .map(|i| read_u32_be(stss, 8 + i * 4).expect("stss entry") as usize - 1)
            .collect();

        let mut samples = Vec::with_capacity(sample_count);
        let mut offset = chunk_offset;
        let mut dts = 0i64;
        for (idx, size) in sizes.into_iter().enumerate() {
            let raw = &bytes[offset..offset + size];
            offset += size;
            let is_sync = syncs.contains(&idx);
            let mut au = Vec::new();
            if idx == 0 || is_sync {
                for set in &param_sets {
                    au.extend_from_slice(&[0, 0, 0, 1]);
                    au.extend_from_slice(set);
                }
            }
            au.extend(length_prefixed_to_annex_b(raw, len_size).expect("fixture sample"));
            let cto = ctos.get(idx).copied().unwrap_or(0);
            let pts_100ns = (i128::from(dts + cto) * 10_000_000 / i128::from(timescale)) as i64;
            dts += deltas.get(idx).copied().unwrap_or(0);
            samples.push((pts_100ns, is_sync, au));
        }
        samples
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn videotoolbox_decodes_fixture_clips_or_skips_when_unavailable() {
        let cases = [
            (
                "gifv_high_bframes.mp4",
                VideoCodec::H264,
                include_bytes!("../../../../tests/fixtures/gifv_high_bframes.mp4").as_slice(),
                false,
            ),
            (
                "hevc_clip.mp4",
                VideoCodec::Hevc,
                include_bytes!("../../../../tests/fixtures/hevc_clip.mp4").as_slice(),
                true,
            ),
        ];

        for (name, codec, raw, check_red) in cases {
            let samples = read_mp4_fixture(raw, codec);
            let config = VodConfig {
                codec,
                width: Some(64),
                height: Some(48),
                extra_data: Vec::new(),
            };
            let mut decoder = match VtDecoder::open_with_hardware(&config, true) {
                Ok(dec) => dec,
                Err(error) => {
                    eprintln!("skipping {name} (VideoToolbox unavailable): {error}");
                    continue;
                }
            };
            let mut reorder = super::super::VodReorder::new(super::super::VOD_MAX_REORDER);
            let mut out = Vec::new();
            let mut skipped = false;
            for (i, (pts, is_sync, au)) in samples.iter().enumerate() {
                match decoder.decode_vod(au, *pts, *is_sync) {
                    Ok(frames) => {
                        for (fpts, pic) in frames {
                            reorder.push_ready(fpts, pic);
                        }
                        reorder.drain_excess(&mut out);
                    }
                    Err(Error::Unavailable(reason)) if i == 0 => {
                        eprintln!("skipping {name} (VideoToolbox session unavailable): {reason}");
                        skipped = true;
                        break;
                    }
                    Err(error) => panic!("{name} sample {i} failed: {error}"),
                }
            }
            if skipped {
                continue;
            }
            for (fpts, pic) in decoder.drain_eos().expect("drain_eos") {
                reorder.push_ready(fpts, pic);
            }
            reorder.drain_all(&mut out);
            assert_eq!(out.len(), samples.len(), "{name}: frame count mismatch");
            assert_eq!((out[0].1.width, out[0].1.height), (64, 48), "{name}");
            assert_eq!(out[0].1.layout, Layout::Nv12, "{name}");
            for pair in out.windows(2) {
                assert!(pair[0].0 < pair[1].0, "{name}: PTS not ascending");
            }
            if check_red {
                let rgba = out[0].1.to_rgba().expect("rgba");
                assert!(
                    rgba[0] > 180 && rgba[1] < 80,
                    "{name}: frame 0 not red: {:?}",
                    &rgba[..4]
                );
            }

            // Flush must discard state and let the next keyframe decode cleanly.
            decoder.flush().expect("flush");
            let mut after = decoder
                .decode_vod(&samples[0].2, 5_000_000, samples[0].1)
                .expect("decode after flush");
            after.extend(decoder.drain_eos().expect("drain after flush"));
            assert_eq!(after.len(), 1, "{name}: post-flush frame count");
            assert_eq!(after[0].0, 5_000_000, "{name}: post-flush PTS");
        }
    }
}
