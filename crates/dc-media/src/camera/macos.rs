//! AVFoundation cameras. Only an explicit capture start requests access or opens a device.
#![allow(unsafe_code)]

use super::frame::{CaptureFormat, FrameSizing, MAX_SAMPLE_BYTES, convert_to_rgba_sized};
use super::{CameraDevice, NOT_FOUND, PixelFormat, Target};
use crate::{Error, Result};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const DENIED: &str = "Camera access is unavailable. Allow Gravecord in System Settings > Privacy & Security > Camera.";
const FRAME_TIMEOUT: Duration = Duration::from_secs(8);

#[repr(C)]
#[derive(Default)]
struct RawFrame {
    bytes: *const u8,
    length: usize,
    width: usize,
    height: usize,
    stride: usize,
}

unsafe extern "C" {
    fn gc_camera_devices(
        context: *mut c_void,
        push: extern "C" fn(*mut c_void, *const c_char, *const c_char),
    );
    fn gc_camera_permission() -> c_int;
    fn gc_camera_request_permission() -> c_int;
    fn gc_camera_open(
        id: *const c_char,
        width: usize,
        height: usize,
        fps: u32,
        error: *mut c_char,
        capacity: usize,
    ) -> *mut c_void;
    fn gc_camera_latest(handle: *mut c_void, frame: *mut RawFrame) -> *mut c_void;
    fn gc_camera_release_frame(handle: *mut c_void);
    fn gc_camera_close(handle: *mut c_void);
}

pub(super) fn devices() -> Result<Vec<CameraDevice>> {
    extern "C" fn push(context: *mut c_void, id: *const c_char, name: *const c_char) {
        if id.is_null() || name.is_null() {
            return;
        }
        // The synchronous callback borrows NUL-terminated UTF-8 from AVFoundation and the caller's list.
        let (devices, id, name) = unsafe {
            (
                &mut *context.cast::<Vec<CameraDevice>>(),
                CStr::from_ptr(id),
                CStr::from_ptr(name),
            )
        };
        let Ok(id) = id.to_str() else {
            return;
        };
        let id = format!("avf:{id}");
        if super::parse_device_id(&id).is_ok() && !devices.iter().any(|device| device.id == id) {
            devices.push(CameraDevice {
                id,
                name: name.to_string_lossy().into_owned(),
            });
        }
    }

    let mut found = Vec::new();
    // The shim visits devices synchronously without retaining the list or callback.
    unsafe { gc_camera_devices(ptr::from_mut(&mut found).cast(), push) };
    Ok(found)
}

struct Capture(NonNull<c_void>);

impl Capture {
    fn open(device: Option<&str>, target: Target) -> Result<Self> {
        let id = device
            .map(CString::new)
            .transpose()
            .map_err(|_| Error::invalid("camera device id holds a NUL"))?;
        let mut error = [0 as c_char; 512];
        // The shim copies the device ID and diagnostic, and returns an owned session on success.
        let raw = unsafe {
            gc_camera_open(
                id.as_ref().map_or(ptr::null(), |id| id.as_ptr()),
                target.width,
                target.height,
                target.fps,
                error.as_mut_ptr(),
                error.len(),
            )
        };
        NonNull::new(raw).map(Self).ok_or_else(|| {
            // The diagnostic buffer starts zeroed and the shim always leaves it NUL-terminated.
            let message = unsafe { CStr::from_ptr(error.as_ptr()) };
            if message.is_empty() {
                Error::unavailable(NOT_FOUND)
            } else {
                Error::unavailable(message.to_string_lossy().into_owned())
            }
        })
    }

    fn take_frame(&self) -> Option<Frame> {
        let mut frame = RawFrame::default();
        // The shim owns the retained and locked pixel buffer until it is released by Frame::drop.
        let handle = NonNull::new(unsafe { gc_camera_latest(self.0.as_ptr(), &mut frame) })?;
        Some(Frame { handle, frame })
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        // Capture owns the session and the shim drains its delegate queue before releasing it.
        unsafe { gc_camera_close(self.0.as_ptr()) };
    }
}

struct Frame {
    handle: NonNull<c_void>,
    frame: RawFrame,
}

impl Frame {
    fn rgba(&self, target: Target) -> Result<Vec<u8>> {
        let RawFrame {
            bytes,
            length,
            width,
            height,
            stride,
        } = self.frame;
        if bytes.is_null() || length == 0 || length > MAX_SAMPLE_BYTES {
            return Err(Error::failed("camera returned an invalid pixel buffer"));
        }
        let stride =
            i32::try_from(stride).map_err(|_| Error::failed("camera stride is too wide"))?;
        // AVFoundation keeps these bytes readable until this guard unlocks and releases the frame.
        let data = unsafe { std::slice::from_raw_parts(bytes, length) };
        convert_to_rgba_sized(
            data,
            0,
            CaptureFormat {
                pixel: PixelFormat::Rgb32,
                width,
                height,
                stride,
            },
            target.width,
            target.height,
            FrameSizing::Letterbox,
        )
        .map(|(_, _, rgba)| rgba)
        .map_err(Error::failed)
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        // This guard owns one locked reference, consumed by the shim.
        unsafe { gc_camera_release_frame(self.handle.as_ptr()) };
    }
}

pub(super) fn run(
    stop: &AtomicBool,
    device: Option<&str>,
    target: Target,
    opened: &mut dyn FnMut(),
    on_rgba: &mut dyn FnMut(Vec<u8>) -> Result<()>,
) -> Result<()> {
    // No permission API is invoked during enumeration. Authorization is requested on this user's Start action.
    let mut permission = unsafe { gc_camera_permission() };
    if permission == 0 {
        if unsafe { gc_camera_request_permission() } == 0 {
            return Err(Error::unavailable(
                "Camera permission requires the packaged macOS app.",
            ));
        }
        while permission == 0 && !stop.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(50));
            permission = unsafe { gc_camera_permission() };
        }
    }
    if stop.load(Ordering::Acquire) {
        return Ok(());
    }
    if permission != 1 {
        return Err(Error::unavailable(DENIED));
    }
    let capture = Capture::open(device, target)?;
    opened();
    let mut last_received = Instant::now();
    let mut last_delivered = None;
    let minimum_interval = Duration::from_secs_f64(0.9 / f64::from(target.fps));
    while !stop.load(Ordering::Acquire) {
        if let Some(frame) = capture.take_frame() {
            let now = Instant::now();
            last_received = now;
            if last_delivered.is_none_or(|time| now - time >= minimum_interval) {
                let rgba = frame.rgba(target)?;
                drop(frame);
                last_delivered = Some(now);
                on_rgba(rgba)?;
            }
        } else if last_received.elapsed() >= FRAME_TIMEOUT {
            return Err(Error::unavailable("The camera stopped delivering frames."));
        } else {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    Ok(())
}
