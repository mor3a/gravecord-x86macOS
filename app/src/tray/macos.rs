//! The menu bar icon on macOS (`NSStatusBar` / `NSStatusItem`) with the official menu
//! (`State::menu`) and icon state. Runs on the main AppKit thread (called from GPUI's `attach`
//! and `refresh`).

use super::{Action, Icon, State};
use crate::net::Update;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObject};
use objc2::{DeclaredClass, MainThreadOnly, class, define_class, msg_send, sel};
use objc2_foundation::{MainThreadMarker, NSData, NSSize, NSString};
use std::cell::Cell;
use std::io::Cursor;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::mpsc::UnboundedSender;

static ONLINE: AtomicBool = AtomicBool::new(false);
static CLOSE_TO_TRAY: AtomicBool = AtomicBool::new(true);
static SENDER: OnceLock<UnboundedSender<Update>> = OnceLock::new();

/// Whether closing the main window hides it to the menu bar instead of quitting.
pub fn hides_on_close() -> bool {
    ONLINE.load(Ordering::Relaxed) && CLOSE_TO_TRAY.load(Ordering::Relaxed)
}

#[derive(Default)]
struct TrayTargetIvars {}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TrayTargetIvars]
    struct TrayTarget;

    impl TrayTarget {
        #[unsafe(method(menuAction:))]
        fn menu_action(&self, item: &AnyObject) {
            let tag: isize = unsafe { msg_send![item, tag] };
            let action = match tag {
                1 => Some(Action::Mute),
                2 => Some(Action::Deafen),
                3 => Some(Action::VoiceSettings),
                4 => Some(Action::Acknowledgements),
                5 => Some(Action::Quit),
                6 => Some(Action::CheckUpdates),
                7 => Some(Action::Camera),
                8 => Some(Action::Disconnect),
                9 => Some(Action::Show),
                _ => None,
            };
            if let Some(action) = action
                && let Some(sender) = SENDER.get()
            {
                let _ = sender.send(Update::Tray(action));
            }
        }
    }
);

impl TrayTarget {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(TrayTargetIvars::default());
        unsafe { msg_send![super(this), init] }
    }
}

pub(super) struct Binding {
    status_item: Retained<AnyObject>,
    target: Retained<TrayTarget>,
    sent: Cell<State>,
}

impl Binding {
    pub(super) fn new(sender: UnboundedSender<Update>, state: State) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        let _ = SENDER.set(sender);
        CLOSE_TO_TRAY.store(state.close_to_tray, Ordering::Relaxed);

        let status_bar: *mut AnyObject = unsafe { msg_send![class!(NSStatusBar), systemStatusBar] };
        if status_bar.is_null() {
            return None;
        }
        // NSVariableStatusItemLength = -1.0
        let raw_item: *mut AnyObject =
            unsafe { msg_send![status_bar, statusItemWithLength: -1.0_f64] };
        let status_item = unsafe { Retained::retain(raw_item)? };
        let target = TrayTarget::new(mtm);

        let binding = Self {
            status_item,
            target,
            sent: Cell::new(state),
        };
        binding.apply(&state);
        ONLINE.store(true, Ordering::Relaxed);
        Some(binding)
    }

    pub(super) fn refresh(&self, state: State) {
        CLOSE_TO_TRAY.store(state.close_to_tray, Ordering::Relaxed);
        if self.sent.replace(state) != state {
            self.apply(&state);
        }
    }

    fn apply(&self, state: &State) {
        self.update_icon(state.icons, state.icon());
        self.update_menu(state);
    }

    fn update_icon(&self, set: crate::branding::IconSet, icon: Icon) {
        let Some((_size, rgba)) = crate::branding::tray_rgba(set, icon, 22) else {
            return;
        };
        let mut png_bytes = Vec::new();
        let Some(img) = image::RgbaImage::from_raw(22, 22, rgba) else {
            return;
        };
        if img
            .write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
            .is_err()
        {
            return;
        }
        let data = NSData::with_bytes(&png_bytes);
        unsafe {
            let alloc: *mut AnyObject = msg_send![class!(NSImage), alloc];
            let ns_image: *mut AnyObject = msg_send![alloc, initWithData: &*data];
            if ns_image.is_null() {
                return;
            }
            let _: () = msg_send![ns_image, setSize: NSSize::new(18.0, 18.0)];
            let button: *mut AnyObject = msg_send![&*self.status_item, button];
            if !button.is_null() {
                let _: () = msg_send![button, setImage: ns_image];
            }
            let _: () = msg_send![ns_image, release];
        }
    }

    fn update_menu(&self, state: &State) {
        unsafe {
            let menu: *mut AnyObject = msg_send![class!(NSMenu), new];
            if menu.is_null() {
                return;
            }
            let _: () = msg_send![menu, setAutoenablesItems: Bool::NO];

            let show_title = NSString::from_str("Open gravecord");
            let empty_key = NSString::from_str("");
            let show_item: *mut AnyObject = msg_send![class!(NSMenuItem), alloc];
            let show_item: *mut AnyObject = msg_send![
                show_item,
                initWithTitle: &*show_title,
                action: sel!(menuAction:),
                keyEquivalent: &*empty_key
            ];
            let _: () = msg_send![show_item, setTarget: &*self.target];
            let _: () = msg_send![show_item, setTag: Action::Show as isize];
            let _: () = msg_send![menu, addItem: show_item];
            let _: () = msg_send![show_item, release];

            let sep: *mut AnyObject = msg_send![class!(NSMenuItem), separatorItem];
            let _: () = msg_send![menu, addItem: sep];

            for (group_index, group) in state.menu().iter().enumerate() {
                if group_index > 0 && !group.is_empty() {
                    let sep: *mut AnyObject = msg_send![class!(NSMenuItem), separatorItem];
                    let _: () = msg_send![menu, addItem: sep];
                }
                for entry in group {
                    let title = NSString::from_str(&entry.label);
                    let item: *mut AnyObject = msg_send![class!(NSMenuItem), alloc];
                    let item: *mut AnyObject = msg_send![
                        item,
                        initWithTitle: &*title,
                        action: sel!(menuAction:),
                        keyEquivalent: &*empty_key
                    ];
                    if let Some(action) = entry.action {
                        let _: () = msg_send![item, setTarget: &*self.target];
                        let _: () = msg_send![item, setTag: action as isize];
                    }
                    let _: () = msg_send![item, setEnabled: Bool::new(entry.enabled)];
                    let state_val: isize = if entry.checked { 1 } else { 0 };
                    let _: () = msg_send![item, setState: state_val];
                    let _: () = msg_send![menu, addItem: item];
                    let _: () = msg_send![item, release];
                }
            }

            let _: () = msg_send![&*self.status_item, setMenu: menu];
            let _: () = msg_send![menu, release];
        }
    }
}

impl Drop for Binding {
    fn drop(&mut self) {
        ONLINE.store(false, Ordering::Relaxed);
        unsafe {
            let status_bar: *mut AnyObject =
                msg_send![class!(NSStatusBar), systemStatusBar];
            if !status_bar.is_null() {
                let _: () = msg_send![status_bar, removeStatusItem: &*self.status_item];
            }
        }
    }
}
