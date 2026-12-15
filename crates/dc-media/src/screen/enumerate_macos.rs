//! Core Graphics source enumeration for the screen share picker.
#![allow(unsafe_code)]

use super::Source;
use super::sources::{DisplayInfo, WindowInfo, assemble};
use crate::{Error, Result};
use std::ffi::{CStr, c_char, c_void};

type SourceCallback = unsafe extern "C" fn(*mut c_void, u32, u32, u32, u32, u32, *const c_char);

#[derive(Default)]
struct Sources {
    displays: Vec<DisplayInfo>,
    windows: Vec<WindowInfo>,
}

#[repr(C)]
#[derive(Default)]
struct WindowDetails {
    pid: u32,
    width: u32,
    height: u32,
}

unsafe extern "C" {
    fn dc_macos_enumerate_sources(callback: SourceCallback, context: *mut c_void) -> i32;
    fn dc_macos_window_details(id: u32, details: *mut WindowDetails) -> bool;
}

unsafe extern "C" fn collect(
    context: *mut c_void,
    id: u32,
    pid: u32,
    width: u32,
    height: u32,
    refresh_hz: u32,
    name: *const c_char,
) {
    // SAFETY: the native function calls synchronously with the original context and a live C string.
    let sources = unsafe { &mut *context.cast::<Sources>() };
    let name = unsafe { CStr::from_ptr(name) }
        .to_string_lossy()
        .into_owned();
    if pid == 0 {
        sources.displays.push(DisplayInfo {
            handle: u64::from(id),
            name,
            width,
            height,
            refresh_hz,
        });
    } else {
        sources.windows.push(WindowInfo {
            hwnd: u64::from(id),
            title: name,
            pid,
            width,
            height,
            visible: true,
            refresh_hz,
            ..Default::default()
        });
    }
}

pub(super) fn sources() -> Result<Vec<Source>> {
    let mut sources = Sources::default();
    // SAFETY: the callback borrows `sources` only for this synchronous enumeration.
    let status =
        unsafe { dc_macos_enumerate_sources(collect, (&mut sources as *mut Sources).cast()) };
    match status {
        0 => Ok(assemble(
            sources.displays,
            sources.windows,
            std::process::id(),
            |_| None,
        )),
        1 => Err(Error::unavailable(
            "Allow Gravecord in System Settings → Privacy & Security → Screen & System Audio Recording, then reopen Gravecord.",
        )),
        _ => Err(Error::unavailable(
            "macOS screen sources could not be enumerated",
        )),
    }
}

fn window_details(id: u64) -> Option<WindowDetails> {
    let id = u32::try_from(id).ok()?;
    let mut details = WindowDetails::default();
    // SAFETY: the native query writes only to this valid output pointer and does not retain it.
    unsafe { dc_macos_window_details(id, &mut details) }.then_some(details)
}

pub(super) fn window_dimensions(id: u64) -> Option<(u32, u32)> {
    window_details(id).map(|details| (details.width, details.height))
}

pub(super) fn window_pid(id: u64) -> Option<u32> {
    window_details(id).map(|details| details.pid)
}
