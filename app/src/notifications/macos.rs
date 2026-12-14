//! macOS desktop notifications (`osascript`), Dock badge (`NSDockTile.setBadgeLabel:`), and
//! Dock bounce (`NSApplication.requestUserAttention:`).

use super::Command;
use crate::net::Update;
use objc2::runtime::AnyObject;
use objc2::{class, msg_send};
use objc2_foundation::NSString;
use std::ffi::c_void;
use std::sync::mpsc::Receiver;
use tokio::sync::mpsc::UnboundedSender;

unsafe extern "C" {
    static _dispatch_main_q: c_void;
    fn dispatch_async_f(
        queue: *const c_void,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}

fn applescript_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' | '\r' => out.push(' '),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

fn show_notification(title: &str, body: &str) {
    let script = format!(
        "display notification \"{}\" with title \"{}\"",
        applescript_escape(body),
        applescript_escape(title)
    );
    let _ = std::process::Command::new("osascript")
        .args(["-e", &script])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

extern "C" fn apply_badge_on_main(ctx: *mut c_void) {
    let label = unsafe { Box::from_raw(ctx.cast::<Option<String>>()) };
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        if app.is_null() {
            return;
        }
        let tile: *mut AnyObject = msg_send![app, dockTile];
        if tile.is_null() {
            return;
        }
        match *label {
            Some(ref text) => {
                let ns = NSString::from_str(text);
                let _: () = msg_send![tile, setBadgeLabel: &*ns];
            }
            None => {
                let nil: *const AnyObject = std::ptr::null();
                let _: () = msg_send![tile, setBadgeLabel: nil];
            }
        }
    }
}

extern "C" fn bounce_dock_on_main(_ctx: *mut c_void) {
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        if app.is_null() {
            return;
        }
        // NSInformationalRequest = 10
        let _: isize = msg_send![app, requestUserAttention: 10_usize];
    }
}

fn set_badge(count: i64) {
    let label = match count {
        ..=-1 => Some("•".to_owned()),
        0 => None,
        1..=99 => Some(count.to_string()),
        _ => Some("99+".to_owned()),
    };
    let boxed = Box::into_raw(Box::new(label));
    unsafe {
        dispatch_async_f(&raw const _dispatch_main_q, boxed.cast(), apply_badge_on_main);
    }
}

fn flash_dock(enabled: bool) {
    if !enabled {
        return;
    }
    unsafe {
        dispatch_async_f(
            &raw const _dispatch_main_q,
            std::ptr::null_mut(),
            bounce_dock_on_main,
        );
    }
}

pub(super) fn run(receiver: Receiver<Command>, _updates: UnboundedSender<Update>) {
    for command in receiver {
        match command {
            Command::Show(notice, _icon) => show_notification(&notice.title, &notice.body),
            Command::Badge(count, _set) => set_badge(count),
            Command::Flash(enabled) => flash_dock(enabled),
            Command::Clear(_) | Command::Window(_) | Command::TaskbarReady => {}
        }
    }
}
