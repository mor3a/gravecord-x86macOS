//! ScreenCaptureKit publishes BGRA on a serial native callback queue. Copy only the frames the
//! shared encoder worker is ready to keep, and leave pacing and codec selection to that worker.

#![allow(unsafe_code)]

use super::SourceId;
use super::worker::{ClosePolicy, SourceState, classify_source_state};
use crate::{Error, Result};
use std::ffi::{CStr, c_char, c_void};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(crate) struct Frame {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
    pub at: Instant,
    pub hdr: bool,
}

#[derive(Debug)]
pub(crate) enum Stale {}

/// ScreenCaptureKit stops emitting frames for a static source. The stream delegate reports an
/// actual capture stop, and the shared worker repeats the most recent picture during idle periods.
pub(crate) fn stale_step(_: Duration, _: u32) -> Option<Stale> {
    None
}

struct Callbacks {
    want: Box<dyn Fn() -> bool + Send + Sync>,
    deliver: Box<dyn Fn(Frame) + Send + Sync>,
    closed: AtomicBool,
    audio: std::sync::Mutex<Option<Box<dyn FnMut(super::audio::AudioChunk) + Send>>>,
}

unsafe extern "C" {
    fn gravecord_screen_capture_start(
        id: u32,
        is_window: bool,
        cursor: bool,
        fps: u32,
        context: *mut c_void,
        want: extern "C" fn(*mut c_void) -> bool,
        frame: extern "C" fn(*mut c_void, *const u8, usize, u32, u32, usize),
        closed: extern "C" fn(*mut c_void),
        audio: Option<extern "C" fn(*mut c_void, *const f32, *const f32, usize)>,
        message: *mut c_char,
        capacity: usize,
    ) -> *mut c_void;
    fn gravecord_screen_has_audio(handle: *mut c_void) -> bool;
    fn gravecord_screen_capture_stop(handle: *mut c_void);
}

extern "C" fn want_frame(context: *mut c_void) -> bool {
    // ScreenCaptureKit serializes all callbacks, and stop drains the queue before freeing the box.
    let callbacks = unsafe { &*context.cast::<Callbacks>() };
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (callbacks.want)())).unwrap_or(false)
}

extern "C" fn deliver_frame(
    context: *mut c_void,
    base: *const u8,
    available: usize,
    width: u32,
    height: u32,
    stride: usize,
) {
    let at = Instant::now();
    let row = width as usize * 4;
    let rows = height as usize;
    if width == 0
        || height == 0
        || width > super::MAX_WIDTH
        || height > super::MAX_HEIGHT
        || stride < row
        || stride
            .saturating_mul(rows.saturating_sub(1))
            .saturating_add(row)
            > available
    {
        return;
    }
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // Native code holds the pixel buffer read lock throughout this call.
        let mut data = Vec::with_capacity(row * rows);
        for y in 0..rows {
            let pixels = unsafe { std::slice::from_raw_parts(base.add(y * stride), row) };
            data.extend_from_slice(pixels);
        }
        let callbacks = unsafe { &*context.cast::<Callbacks>() };
        (callbacks.deliver)(Frame {
            width,
            height,
            data,
            at,
            hdr: false,
        });
    }));
}

extern "C" fn capture_closed(context: *mut c_void) {
    let callbacks = unsafe { &*context.cast::<Callbacks>() };
    callbacks.closed.store(true, Ordering::Release);
}

extern "C" fn deliver_audio(
    context: *mut c_void,
    first: *const f32,
    second: *const f32,
    frames: usize,
) {
    if first.is_null() || frames == 0 || frames > 480_000 {
        return;
    }
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let callbacks = unsafe { &*context.cast::<Callbacks>() };
        let mut guard = callbacks.audio.lock().unwrap_or_else(|e| e.into_inner());
        let Some(callback) = guard.as_mut() else {
            return;
        };
        let left = unsafe {
            std::slice::from_raw_parts(first, frames * if second.is_null() { 2 } else { 1 })
        };
        let right = if second.is_null() {
            None
        } else {
            Some(unsafe { std::slice::from_raw_parts(second, frames) })
        };
        for offset in (0..frames).step_by(4800) {
            let end = (offset + 4800).min(frames);
            let mut samples = Vec::with_capacity((end - offset) * 2);
            if let Some(right) = right {
                for i in offset..end {
                    samples.extend_from_slice(&[left[i], right[i]]);
                }
            } else {
                samples.extend_from_slice(&left[offset * 2..end * 2]);
            }
            super::audio::sanitize(&mut samples);
            callback(super::audio::AudioChunk { samples });
        }
    }));
}

pub(crate) struct Capture {
    handle: NonNull<c_void>,
    callbacks: NonNull<Callbacks>,
}

impl Capture {
    pub(crate) fn start(
        source: SourceId,
        cursor: bool,
        fps: u32,
        cancel: &AtomicBool,
        want: impl Fn() -> bool + Send + Sync + 'static,
        deliver: impl Fn(Frame) + Send + Sync + 'static,
        _on_closed: impl Fn() + Send + 'static,
        audio: Option<Box<dyn FnMut(super::audio::AudioChunk) + Send>>,
    ) -> Result<Self> {
        if cancel.load(Ordering::Acquire) {
            return Err(Error::unavailable("screen capture was cancelled"));
        }
        let (id, is_window) = match source {
            SourceId::Display(id) => (id, false),
            SourceId::Window(id) => (id, true),
        };
        let id = u32::try_from(id).map_err(|_| Error::invalid("invalid macOS screen source"))?;
        let has_audio = audio.is_some();
        let callbacks = NonNull::from(Box::leak(Box::new(Callbacks {
            want: Box::new(want),
            deliver: Box::new(deliver),
            closed: AtomicBool::new(false),
            audio: std::sync::Mutex::new(audio),
        })));
        let mut message = [0 as c_char; 1024];
        let handle = unsafe {
            gravecord_screen_capture_start(
                id,
                is_window,
                cursor,
                fps,
                callbacks.as_ptr().cast(),
                want_frame,
                deliver_frame,
                capture_closed,
                has_audio.then_some(deliver_audio),
                message.as_mut_ptr(),
                message.len(),
            )
        };
        let handle = NonNull::new(handle).ok_or_else(|| {
            // Native startup only fails once the callback queue has been detached.
            unsafe { drop(Box::from_raw(callbacks.as_ptr())) };
            let details = unsafe { CStr::from_ptr(message.as_ptr()) }.to_string_lossy();
            Error::unavailable(format!("macOS screen capture could not start: {details}"))
        })?;
        let capture = Self { handle, callbacks };
        if cancel.load(Ordering::Acquire) {
            return Err(Error::unavailable("screen capture was cancelled"));
        }
        Ok(capture)
    }

    pub(crate) fn has_audio(&self) -> bool {
        // The capture owns the live SCStream until Drop.
        unsafe { gravecord_screen_has_audio(self.handle.as_ptr()) }
    }

    pub(crate) fn hdr_capable(&self) -> bool {
        false
    }

    pub(crate) fn pump_events(&self) {}

    pub(crate) fn is_source_alive(&self) -> bool {
        // The callback box stays alive until after the native queue has detached.
        !unsafe { self.callbacks.as_ref() }
            .closed
            .load(Ordering::Acquire)
    }

    pub(crate) fn source_state(&mut self, stop_requested: bool) -> SourceState {
        classify_source_state(
            stop_requested,
            !self.is_source_alive(),
            false,
            ClosePolicy {
                close_confirms_gone: true,
                poll_source_while_open: false,
            },
            None,
        )
    }

    pub(crate) fn refresh(&self, step: Stale) -> bool {
        match step {}
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        unsafe {
            gravecord_screen_capture_stop(self.handle.as_ptr());
            drop(Box::from_raw(self.callbacks.as_ptr()));
        }
    }
}
