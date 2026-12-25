//! macOS desktop notifications (`UNUserNotificationCenter`), Dock badge (`NSDockTile.setBadgeLabel:`), and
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

unsafe extern "C" {
    fn gc_notifications_start(
        callback: extern "C" fn(u64),
        report: extern "C" fn(*const std::ffi::c_char),
    );
    fn gc_notifications_show(
        channel: u64,
        message: u64,
        title: *const std::ffi::c_char,
        body: *const std::ffi::c_char,
        icon: *const std::ffi::c_char,
    );
    fn gc_notifications_clear(channel: u64);
    fn gc_notifications_clear_all();
}

static UPDATES: std::sync::Mutex<Option<UnboundedSender<Update>>> = std::sync::Mutex::new(None);

extern "C" fn open_channel(channel: u64) {
    if let Ok(sender) = UPDATES.lock()
        && let Some(sender) = sender.as_ref()
    {
        let _ = sender.send(Update::NotificationClicked(channel));
    }
}

extern "C" fn report(line: *const std::ffi::c_char) {
    if line.is_null() {
        return;
    }
    // SAFETY: the bridge passes a terminated string that lives through the call.
    let line = unsafe { std::ffi::CStr::from_ptr(line) }.to_string_lossy();
    tracing::warn!("{line}");
}

fn show_notification(notice: &super::Notice, icon: Option<&std::path::Path>) {
    use std::os::unix::ffi::OsStrExt;
    let icon = icon.and_then(|path| std::ffi::CString::new(path.as_os_str().as_bytes()).ok());
    let title = std::ffi::CString::new(notice.title.replace('\0', "")).unwrap_or_default();
    let body = std::ffi::CString::new(notice.body.replace('\0', "")).unwrap_or_default();
    // The native bridge copies the strings before returning.
    unsafe {
        gc_notifications_show(
            notice.channel,
            notice.message,
            title.as_ptr(),
            body.as_ptr(),
            icon.as_ref().map_or(std::ptr::null(), |icon| icon.as_ptr()),
        )
    }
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
        dispatch_async_f(
            &raw const _dispatch_main_q,
            boxed.cast(),
            apply_badge_on_main,
        );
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

pub(super) fn run(receiver: Receiver<Command>, updates: UnboundedSender<Update>) {
    if let Ok(mut sender) = UPDATES.lock() {
        *sender = Some(updates);
    }
    unsafe { gc_notifications_start(open_channel, report) };
    for command in receiver {
        match command {
            Command::Show(notice, icon) => show_notification(&notice, icon.as_deref()),
            Command::Badge(count, _set) => set_badge(count),
            Command::Flash(enabled) => flash_dock(enabled),
            Command::Clear(channel) => unsafe { gc_notifications_clear(channel) },
            Command::ClearAll => unsafe { gc_notifications_clear_all() },
            Command::Window(_) | Command::TaskbarReady => {}
        }
    }
}
