//! The native macOS menu bar: menu definitions, snapshot-gated updates, key bindings, and action dispatch.
//! Only compiled on macOS; Windows and Linux do not build this module.

use gpui::{App, KeyBinding, Menu, MenuItem, OsAction, SystemMenuType};
use std::cell::Cell;

gpui::actions!(
    gravecord,
    [
        QuitApp,
        CheckForUpdates,
        OpenPreferences,
        HideApp,
        HideOthers,
        ShowAll,
        NewMessage,
        AddServer,
        UploadFile,
        CloseWindow,
        EditUndo,
        EditRedo,
        EditCut,
        EditCopy,
        EditPaste,
        EditSelectAll,
        FindInChannel,
        ToggleMemberList,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        ToggleLiquidGlass,
        ToggleFullScreen,
        QuickSwitcher,
        NavigateBack,
        NavigateForward,
        PreviousUnreadChannel,
        NextUnreadChannel,
        ToggleInbox,
        GoDirectMessages,
        VoiceToggleMute,
        VoiceToggleDeafen,
        VoiceToggleCamera,
        VoiceShareScreen,
        VoiceDisconnect,
        MinimizeWindow,
        ZoomWindow,
        BringAllToFront,
        ShowKeyboardShortcuts,
        ReportAnIssue,
    ]
);

/// Comparable state snapshot that drives menu item labels, check marks, and enablement.
/// Menus are rebuilt only when this value changes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MenuSnapshot {
    pub logged_in: bool,
    pub layers_open: bool,
    pub can_upload: bool,
    pub can_find: bool,
    pub can_toggle_members: bool,
    pub members_shown: bool,
    pub fullscreen: bool,
    pub glass_supported: bool,
    pub glass_enabled: bool,
    pub glass_disabled: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub in_call: bool,
    pub can_mute: bool,
    pub muted: bool,
    pub can_deafen: bool,
    pub deafened: bool,
    pub camera_on: bool,
    pub streaming: bool,
    pub updates_available: bool,
}

impl MenuSnapshot {
    pub(crate) fn logged_out(fullscreen: bool) -> Self {
        Self {
            fullscreen,
            glass_supported: crate::window_frame::material::supported(),
            glass_enabled: crate::window_frame::material::enabled(),
            glass_disabled: crate::window_frame::reduce_transparency(),
            updates_available: crate::updater::macos_available(),
            ..Self::default()
        }
    }
}

/// Commands dispatched onto `crate::ui::Root`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MenuCommand {
    OpenSettings,
    NewMessage,
    AddServer,
    UploadFile,
    FindInChannel,
    ToggleMemberList,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    QuickSwitcher,
    NavigateBack,
    NavigateForward,
    PreviousUnreadChannel,
    NextUnreadChannel,
    ToggleInbox,
    DirectMessages,
    VoiceMute,
    VoiceDeafen,
    VoiceCamera,
    VoiceShareScreen,
    VoiceDisconnect,
    KeyboardShortcuts,
}

impl MenuCommand {
    fn restores_window(self) -> bool {
        !matches!(
            self,
            Self::ZoomIn
                | Self::ZoomOut
                | Self::ZoomReset
                | Self::VoiceMute
                | Self::VoiceDeafen
                | Self::VoiceCamera
                | Self::VoiceShareScreen
                | Self::VoiceDisconnect
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActionKind {
    Root(MenuCommand),
    CheckForUpdates,
    HideApp,
    HideOthers,
    ShowAll,
    QuitApp,
    CloseWindow,
    EditUndo,
    EditRedo,
    EditCut,
    EditCopy,
    EditPaste,
    EditSelectAll,
    ToggleLiquidGlass,
    ToggleFullScreen,
    MinimizeWindow,
    ZoomWindow,
    BringAllToFront,
    ReportAnIssue,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ItemSpec {
    Separator,
    Services,
    Action {
        name: &'static str,
        action: ActionKind,
        checked: bool,
        disabled: bool,
    },
}

impl ItemSpec {
    fn action(name: &'static str, action: ActionKind) -> Self {
        Self::Action {
            name,
            action,
            checked: false,
            disabled: false,
        }
    }

    fn checked(mut self, value: bool) -> Self {
        if let Self::Action { checked, .. } = &mut self {
            *checked = value;
        }
        self
    }

    fn disabled(mut self, value: bool) -> Self {
        if let Self::Action { disabled, .. } = &mut self {
            *disabled = value;
        }
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MenuSpec {
    name: &'static str,
    items: Vec<ItemSpec>,
}

/// Pure conversion from the current state snapshot to the macOS menu bar structure.
fn menu_model(s: MenuSnapshot) -> Vec<MenuSpec> {
    let mut app_items = vec![
        ItemSpec::action("Settings…", ActionKind::Root(MenuCommand::OpenSettings))
            .disabled(!s.logged_in),
    ];
    if s.updates_available {
        app_items.push(ItemSpec::action(
            "Check for Updates…",
            ActionKind::CheckForUpdates,
        ));
    }
    app_items.extend([
        ItemSpec::Separator,
        ItemSpec::Services,
        ItemSpec::Separator,
        ItemSpec::action("Hide Gravecord", ActionKind::HideApp),
        ItemSpec::action("Hide Others", ActionKind::HideOthers),
        ItemSpec::action("Show All", ActionKind::ShowAll),
        ItemSpec::Separator,
        ItemSpec::action("Quit Gravecord", ActionKind::QuitApp),
    ]);

    let file_items = vec![
        ItemSpec::action("New Message", ActionKind::Root(MenuCommand::NewMessage))
            .disabled(!s.logged_in),
        ItemSpec::action("Add a Server…", ActionKind::Root(MenuCommand::AddServer))
            .disabled(!s.logged_in),
        ItemSpec::action("Upload a File…", ActionKind::Root(MenuCommand::UploadFile))
            .disabled(!s.logged_in || !s.can_upload),
        ItemSpec::Separator,
        ItemSpec::action("Close Window", ActionKind::CloseWindow),
    ];

    let edit_items = vec![
        ItemSpec::action("Undo", ActionKind::EditUndo),
        ItemSpec::action("Redo", ActionKind::EditRedo),
        ItemSpec::Separator,
        ItemSpec::action("Cut", ActionKind::EditCut),
        ItemSpec::action("Copy", ActionKind::EditCopy),
        ItemSpec::action("Paste", ActionKind::EditPaste),
        ItemSpec::action("Select All", ActionKind::EditSelectAll),
        ItemSpec::Separator,
        ItemSpec::action("Find", ActionKind::Root(MenuCommand::FindInChannel))
            .disabled(!s.logged_in || !s.can_find),
    ];

    let members_label = if s.logged_in && s.members_shown {
        "Hide Member List"
    } else {
        "Show Member List"
    };
    let mut view_items = vec![
        ItemSpec::action(members_label, ActionKind::Root(MenuCommand::ToggleMemberList))
            .disabled(!s.logged_in || !s.can_toggle_members),
        ItemSpec::Separator,
        ItemSpec::action("Actual Size", ActionKind::Root(MenuCommand::ZoomReset))
            .disabled(!s.logged_in),
        ItemSpec::action("Zoom In", ActionKind::Root(MenuCommand::ZoomIn))
            .disabled(!s.logged_in),
        ItemSpec::action("Zoom Out", ActionKind::Root(MenuCommand::ZoomOut))
            .disabled(!s.logged_in),
    ];
    if s.glass_supported {
        view_items.push(ItemSpec::Separator);
        view_items.push(
            ItemSpec::action("Liquid Glass", ActionKind::ToggleLiquidGlass)
                .checked(s.glass_enabled)
                .disabled(s.glass_disabled),
        );
    }
    view_items.push(ItemSpec::Separator);
    view_items.push(ItemSpec::action(
        if s.fullscreen {
            "Exit Full Screen"
        } else {
            "Enter Full Screen"
        },
        ActionKind::ToggleFullScreen,
    ));

    let go_items = vec![
        ItemSpec::action("Quick Switcher", ActionKind::Root(MenuCommand::QuickSwitcher))
            .disabled(!s.logged_in || s.layers_open),
        ItemSpec::Separator,
        ItemSpec::action("Back", ActionKind::Root(MenuCommand::NavigateBack))
            .disabled(!s.logged_in || !s.can_go_back),
        ItemSpec::action("Forward", ActionKind::Root(MenuCommand::NavigateForward))
            .disabled(!s.logged_in || !s.can_go_forward),
        ItemSpec::Separator,
        ItemSpec::action(
            "Previous Unread Channel",
            ActionKind::Root(MenuCommand::PreviousUnreadChannel),
        )
        .disabled(!s.logged_in),
        ItemSpec::action(
            "Next Unread Channel",
            ActionKind::Root(MenuCommand::NextUnreadChannel),
        )
        .disabled(!s.logged_in),
        ItemSpec::Separator,
        ItemSpec::action("Inbox", ActionKind::Root(MenuCommand::ToggleInbox))
            .disabled(!s.logged_in || s.layers_open),
        ItemSpec::action(
            "Direct Messages",
            ActionKind::Root(MenuCommand::DirectMessages),
        )
        .disabled(!s.logged_in),
    ];

    let camera_label = if s.logged_in && s.in_call && s.camera_on {
        "Turn Off Camera"
    } else {
        "Turn On Camera"
    };
    let screen_label = if s.logged_in && s.in_call && s.streaming {
        "Stop Sharing"
    } else {
        "Share Your Screen…"
    };
    let voice_items = vec![
        ItemSpec::action("Mute", ActionKind::Root(MenuCommand::VoiceMute))
            .checked(s.logged_in && s.muted)
            .disabled(!s.logged_in || !s.can_mute),
        ItemSpec::action("Deafen", ActionKind::Root(MenuCommand::VoiceDeafen))
            .checked(s.logged_in && s.deafened)
            .disabled(!s.logged_in || !s.can_deafen),
        ItemSpec::Separator,
        ItemSpec::action(camera_label, ActionKind::Root(MenuCommand::VoiceCamera))
            .disabled(!s.logged_in || !s.in_call),
        ItemSpec::action(screen_label, ActionKind::Root(MenuCommand::VoiceShareScreen))
            .disabled(!s.logged_in || !s.in_call),
        ItemSpec::Separator,
        ItemSpec::action("Disconnect", ActionKind::Root(MenuCommand::VoiceDisconnect))
            .disabled(!s.logged_in || !s.in_call),
    ];

    let window_items = vec![
        ItemSpec::action("Minimize", ActionKind::MinimizeWindow),
        ItemSpec::action("Zoom", ActionKind::ZoomWindow),
        ItemSpec::Separator,
        ItemSpec::action("Bring All to Front", ActionKind::BringAllToFront),
    ];

    let help_items = vec![
        ItemSpec::action(
            "Keyboard Shortcuts",
            ActionKind::Root(MenuCommand::KeyboardShortcuts),
        )
        .disabled(!s.logged_in),
        ItemSpec::action("Report an Issue", ActionKind::ReportAnIssue),
    ];

    vec![
        MenuSpec {
            name: "Gravecord",
            items: app_items,
        },
        MenuSpec {
            name: "File",
            items: file_items,
        },
        MenuSpec {
            name: "Edit",
            items: edit_items,
        },
        MenuSpec {
            name: "View",
            items: view_items,
        },
        MenuSpec {
            name: "Go",
            items: go_items,
        },
        MenuSpec {
            name: "Voice",
            items: voice_items,
        },
        MenuSpec {
            name: "Window",
            items: window_items,
        },
        MenuSpec {
            name: "Help",
            items: help_items,
        },
    ]
}

fn item_to_gpui(item: ItemSpec) -> MenuItem {
    match item {
        ItemSpec::Separator => MenuItem::separator(),
        ItemSpec::Services => MenuItem::os_submenu("Services", SystemMenuType::Services),
        ItemSpec::Action {
            name,
            action,
            checked,
            disabled,
        } => {
            // GPUI's macOS delegate validates items via `cx.is_action_available`, which returns true
            // for every globally registered action. Binding disabled items to `gpui::NoAction`
            // keeps them disabled in AppKit without altering `NSMenu.autoenablesItems`.
            let built = match action {
                ActionKind::EditUndo => MenuItem::os_action(name, EditUndo, OsAction::Undo),
                ActionKind::EditRedo => MenuItem::os_action(name, EditRedo, OsAction::Redo),
                ActionKind::EditCut => MenuItem::os_action(name, EditCut, OsAction::Cut),
                ActionKind::EditCopy => MenuItem::os_action(name, EditCopy, OsAction::Copy),
                ActionKind::EditPaste => MenuItem::os_action(name, EditPaste, OsAction::Paste),
                ActionKind::EditSelectAll => {
                    MenuItem::os_action(name, EditSelectAll, OsAction::SelectAll)
                }
                _ if disabled => MenuItem::action(name, gpui::NoAction),
                ActionKind::Root(cmd) => match cmd {
                    MenuCommand::OpenSettings => MenuItem::action(name, OpenPreferences),
                    MenuCommand::NewMessage => MenuItem::action(name, NewMessage),
                    MenuCommand::AddServer => MenuItem::action(name, AddServer),
                    MenuCommand::UploadFile => MenuItem::action(name, UploadFile),
                    MenuCommand::FindInChannel => MenuItem::action(name, FindInChannel),
                    MenuCommand::ToggleMemberList => MenuItem::action(name, ToggleMemberList),
                    MenuCommand::ZoomIn => MenuItem::action(name, ZoomIn),
                    MenuCommand::ZoomOut => MenuItem::action(name, ZoomOut),
                    MenuCommand::ZoomReset => MenuItem::action(name, ZoomReset),
                    MenuCommand::QuickSwitcher => MenuItem::action(name, QuickSwitcher),
                    MenuCommand::NavigateBack => MenuItem::action(name, NavigateBack),
                    MenuCommand::NavigateForward => MenuItem::action(name, NavigateForward),
                    MenuCommand::PreviousUnreadChannel => {
                        MenuItem::action(name, PreviousUnreadChannel)
                    }
                    MenuCommand::NextUnreadChannel => MenuItem::action(name, NextUnreadChannel),
                    MenuCommand::ToggleInbox => MenuItem::action(name, ToggleInbox),
                    MenuCommand::DirectMessages => MenuItem::action(name, GoDirectMessages),
                    MenuCommand::VoiceMute => MenuItem::action(name, VoiceToggleMute),
                    MenuCommand::VoiceDeafen => MenuItem::action(name, VoiceToggleDeafen),
                    MenuCommand::VoiceCamera => MenuItem::action(name, VoiceToggleCamera),
                    MenuCommand::VoiceShareScreen => MenuItem::action(name, VoiceShareScreen),
                    MenuCommand::VoiceDisconnect => MenuItem::action(name, VoiceDisconnect),
                    MenuCommand::KeyboardShortcuts => MenuItem::action(name, ShowKeyboardShortcuts),
                },
                ActionKind::CheckForUpdates => MenuItem::action(name, CheckForUpdates),
                ActionKind::HideApp => MenuItem::action(name, HideApp),
                ActionKind::HideOthers => MenuItem::action(name, HideOthers),
                ActionKind::ShowAll => MenuItem::action(name, ShowAll),
                ActionKind::QuitApp => MenuItem::action(name, QuitApp),
                ActionKind::CloseWindow => MenuItem::action(name, CloseWindow),
                ActionKind::ToggleLiquidGlass => MenuItem::action(name, ToggleLiquidGlass),
                ActionKind::ToggleFullScreen => MenuItem::action(name, ToggleFullScreen),
                ActionKind::MinimizeWindow => MenuItem::action(name, MinimizeWindow),
                ActionKind::ZoomWindow => MenuItem::action(name, ZoomWindow),
                ActionKind::BringAllToFront => MenuItem::action(name, BringAllToFront),
                ActionKind::ReportAnIssue => MenuItem::action(name, ReportAnIssue),
            };
            built.checked(checked).disabled(disabled)
        }
    }
}

fn to_gpui_menus(specs: Vec<MenuSpec>) -> Vec<Menu> {
    specs
        .into_iter()
        .map(|spec| Menu {
            name: spec.name.into(),
            items: spec.items.into_iter().map(item_to_gpui).collect(),
            disabled: false,
        })
        .collect()
}

thread_local! {
    static LAST_SNAPSHOT: Cell<Option<MenuSnapshot>> = const { Cell::new(None) };
}

/// Rebuilds the macOS menu bar only when `snapshot` differs from the last applied value.
pub(crate) fn sync(cx: &App, snapshot: MenuSnapshot) {
    let changed = LAST_SNAPSHOT.with(|last| {
        if last.get() == Some(snapshot) {
            false
        } else {
            last.set(Some(snapshot));
            true
        }
    });
    if changed {
        cx.set_menus(to_gpui_menus(menu_model(snapshot)));
    }
}

pub(crate) fn sync_logged_out(cx: &App, fullscreen: bool) {
    sync(cx, MenuSnapshot::logged_out(fullscreen));
}

fn with_root(cx: &mut App, target: &crate::RestoreTarget, command: MenuCommand) {
    let target = target.borrow().clone();
    // Defer past active window action dispatch so `window.update` does not hit a leased window slot.
    cx.defer(move |cx| {
        if crate::plugins::passcode_lock::locked() {
            return;
        }
        if let Some((window, Some(shell))) = target {
            let _ = window.update(cx, |_, window, cx| {
                if command.restores_window() {
                    crate::notifications::restore_window(window);
                }
                if let Some(root) = shell.read(cx).root() {
                    root.update(cx, |root, cx| {
                        root.run_menu_command(command, window, cx);
                    });
                }
            });
        }
    });
}

fn with_active_window(
    cx: &mut App,
    f: impl FnOnce(&mut gpui::Window, &mut App) + 'static,
) {
    // Defer past active window action dispatch so `window.update` does not hit a leased window slot.
    cx.defer(move |cx| {
        if let Some(window) = cx.active_window() {
            let _ = window.update(cx, |_, window, cx| f(window, cx));
        }
    });
}

fn bring_all_to_front() {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    // SAFETY: runs on the AppKit main thread; `arrangeInFront:` accepts a null sender.
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        if !app.is_null() {
            let _: () = msg_send![app, arrangeInFront: std::ptr::null::<AnyObject>()];
        }
    }
}

fn open_issues(cx: &App) {
    if crate::storage::is_capture_run() {
        tracing::info!("menu bar: report an issue (capture no-op)");
    } else {
        let url = format!(
            "{}/issues/new",
            crate::updater::repository().trim_end_matches('/')
        );
        cx.open_url(&url);
    }
}

/// Registers menu actions, non-conflicting key bindings, and the initial menu bar.
pub(crate) fn install(cx: &mut App, target: crate::RestoreTarget) {
    macro_rules! bind_root {
        ($action:ty, $cmd:expr) => {{
            let target = target.clone();
            cx.on_action(move |_: &$action, cx| {
                with_root(cx, &target, $cmd);
            });
        }};
    }

    cx.on_action(|_: &QuitApp, cx| cx.quit());
    cx.on_action(|_: &CheckForUpdates, _| {
        crate::updater::request_check();
    });
    cx.on_action(|_: &HideApp, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &MinimizeWindow, cx| {
        with_active_window(cx, |window, _| window.minimize_window());
    });
    cx.on_action(|_: &ZoomWindow, cx| {
        with_active_window(cx, |window, _| window.zoom_window());
    });
    cx.on_action(|_: &CloseWindow, cx| {
        with_active_window(cx, |window, cx| {
            if window.close_requested(cx) {
                window.remove_window();
            }
        });
    });
    cx.on_action(|_: &ToggleFullScreen, cx| {
        with_active_window(cx, |window, _| window.toggle_fullscreen());
    });
    cx.on_action(|_: &BringAllToFront, _| bring_all_to_front());
    cx.on_action(|_: &ReportAnIssue, cx| open_issues(cx));

    {
        let target = target.clone();
        cx.on_action(move |_: &ToggleLiquidGlass, cx| {
            let target = target.borrow().clone();
            cx.defer(move |cx| {
                if !crate::window_frame::material::supported()
                    || crate::window_frame::reduce_transparency()
                {
                    return;
                }
                let on = !crate::window_frame::material::enabled();
                crate::window_frame::material::set(on);
                // The whole window changes, also the parts kept from an earlier frame.
                cx.refresh_windows();
                if let Some((window, shell)) = target {
                    let _ = window.update(cx, |_, window, cx| {
                        let root = shell
                            .as_ref()
                            .and_then(|shell| shell.read(cx).root())
                            .filter(|_| !crate::plugins::passcode_lock::locked());
                        if let Some(root) = root {
                            root.update(cx, |root, cx| {
                                root.sync_menu_bar(window, cx);
                                cx.notify();
                            });
                        } else {
                            sync_logged_out(cx, window.is_fullscreen());
                        }
                    });
                }
            });
        });
    }

    bind_root!(OpenPreferences, MenuCommand::OpenSettings);
    bind_root!(NewMessage, MenuCommand::NewMessage);
    bind_root!(AddServer, MenuCommand::AddServer);
    bind_root!(UploadFile, MenuCommand::UploadFile);
    bind_root!(FindInChannel, MenuCommand::FindInChannel);
    bind_root!(ToggleMemberList, MenuCommand::ToggleMemberList);
    bind_root!(ZoomIn, MenuCommand::ZoomIn);
    bind_root!(ZoomOut, MenuCommand::ZoomOut);
    bind_root!(ZoomReset, MenuCommand::ZoomReset);
    bind_root!(QuickSwitcher, MenuCommand::QuickSwitcher);
    bind_root!(NavigateBack, MenuCommand::NavigateBack);
    bind_root!(NavigateForward, MenuCommand::NavigateForward);
    bind_root!(PreviousUnreadChannel, MenuCommand::PreviousUnreadChannel);
    bind_root!(NextUnreadChannel, MenuCommand::NextUnreadChannel);
    bind_root!(ToggleInbox, MenuCommand::ToggleInbox);
    bind_root!(GoDirectMessages, MenuCommand::DirectMessages);
    bind_root!(VoiceToggleMute, MenuCommand::VoiceMute);
    bind_root!(VoiceToggleDeafen, MenuCommand::VoiceDeafen);
    bind_root!(VoiceToggleCamera, MenuCommand::VoiceCamera);
    bind_root!(VoiceShareScreen, MenuCommand::VoiceShareScreen);
    bind_root!(VoiceDisconnect, MenuCommand::VoiceDisconnect);
    bind_root!(ShowKeyboardShortcuts, MenuCommand::KeyboardShortcuts);

    // Only bind shortcuts not owned by `keyboard.rs`, `editor_format.rs`, or `settings/keybinds.rs`.
    // `cmd-+` is first so the View menu shows Command+Plus; `cmd-=` handles the unshifted US key.
    cx.bind_keys([
        KeyBinding::new("cmd-q", QuitApp, None),
        KeyBinding::new("cmd-,", OpenPreferences, None),
        KeyBinding::new("cmd-h", HideApp, None),
        KeyBinding::new("cmd-alt-h", HideOthers, None),
        KeyBinding::new("cmd-m", MinimizeWindow, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-+", ZoomIn, None),
        KeyBinding::new("cmd-=", ZoomIn, None),
        KeyBinding::new("cmd--", ZoomOut, None),
        KeyBinding::new("cmd-0", ZoomReset, None),
        KeyBinding::new("ctrl-cmd-f", ToggleFullScreen, None),
    ]);

    sync_logged_out(cx, false);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find_item<'a>(menus: &'a [MenuSpec], menu_name: &str, item_name: &str) -> &'a ItemSpec {
        let menu = menus
            .iter()
            .find(|menu| menu.name == menu_name)
            .unwrap_or_else(|| panic!("missing menu {menu_name}"));
        menu.items
            .iter()
            .find(|item| matches!(item, ItemSpec::Action { name, .. } if *name == item_name))
            .unwrap_or_else(|| panic!("missing item {item_name} in {menu_name}"))
    }

    fn item_flags(menus: &[MenuSpec], menu_name: &str, item_name: &str) -> (bool, bool) {
        match find_item(menus, menu_name, item_name) {
            ItemSpec::Action {
                checked, disabled, ..
            } => (*checked, *disabled),
            _ => unreachable!(),
        }
    }

    fn has_item(menus: &[MenuSpec], menu_name: &str, item_name: &str) -> bool {
        menus
            .iter()
            .find(|menu| menu.name == menu_name)
            .is_some_and(|menu| {
                menu.items
                    .iter()
                    .any(|item| matches!(item, ItemSpec::Action { name, .. } if *name == item_name))
            })
    }

    #[test]
    fn logged_out_disables_session_items_and_keeps_app_window_and_help() {
        let menus = menu_model(MenuSnapshot {
            logged_in: false,
            // Even if stale flags are true, logged_in == false keeps session items off and unchecked.
            in_call: true,
            muted: true,
            deafened: true,
            can_mute: true,
            can_deafen: true,
            can_upload: true,
            can_find: true,
            can_toggle_members: true,
            members_shown: true,
            camera_on: true,
            streaming: true,
            can_go_back: true,
            can_go_forward: true,
            ..MenuSnapshot::default()
        });
        let names: Vec<&str> = menus.iter().map(|menu| menu.name).collect();
        assert_eq!(
            names,
            vec!["Gravecord", "File", "Edit", "View", "Go", "Voice", "Window", "Help"]
        );

        assert_eq!(item_flags(&menus, "Gravecord", "Settings…"), (false, true));
        assert!(!has_item(&menus, "Gravecord", "Check for Updates…"));
        assert_eq!(
            item_flags(&menus, "Gravecord", "Hide Gravecord"),
            (false, false)
        );
        assert_eq!(
            item_flags(&menus, "Gravecord", "Hide Others"),
            (false, false)
        );
        assert_eq!(item_flags(&menus, "Gravecord", "Show All"), (false, false));
        assert_eq!(
            item_flags(&menus, "Gravecord", "Quit Gravecord"),
            (false, false)
        );

        assert_eq!(item_flags(&menus, "File", "New Message"), (false, true));
        assert_eq!(item_flags(&menus, "File", "Add a Server…"), (false, true));
        assert_eq!(item_flags(&menus, "File", "Upload a File…"), (false, true));
        assert_eq!(item_flags(&menus, "File", "Close Window"), (false, false));

        assert_eq!(item_flags(&menus, "Edit", "Find"), (false, true));
        assert_eq!(
            item_flags(&menus, "View", "Show Member List"),
            (false, true)
        );
        assert_eq!(item_flags(&menus, "View", "Actual Size"), (false, true));
        assert_eq!(item_flags(&menus, "View", "Zoom In"), (false, true));
        assert_eq!(item_flags(&menus, "View", "Zoom Out"), (false, true));
        assert!(!has_item(&menus, "View", "Liquid Glass"));
        assert_eq!(
            item_flags(&menus, "View", "Enter Full Screen"),
            (false, false)
        );

        assert_eq!(item_flags(&menus, "Go", "Quick Switcher"), (false, true));
        assert_eq!(item_flags(&menus, "Go", "Back"), (false, true));
        assert_eq!(item_flags(&menus, "Go", "Forward"), (false, true));
        assert_eq!(
            item_flags(&menus, "Go", "Previous Unread Channel"),
            (false, true)
        );
        assert_eq!(
            item_flags(&menus, "Go", "Next Unread Channel"),
            (false, true)
        );
        assert_eq!(item_flags(&menus, "Go", "Inbox"), (false, true));
        assert_eq!(item_flags(&menus, "Go", "Direct Messages"), (false, true));

        assert_eq!(item_flags(&menus, "Voice", "Mute"), (false, true));
        assert_eq!(item_flags(&menus, "Voice", "Deafen"), (false, true));
        assert_eq!(
            item_flags(&menus, "Voice", "Turn On Camera"),
            (false, true)
        );
        assert_eq!(
            item_flags(&menus, "Voice", "Share Your Screen…"),
            (false, true)
        );
        assert_eq!(item_flags(&menus, "Voice", "Disconnect"), (false, true));

        assert_eq!(item_flags(&menus, "Window", "Minimize"), (false, false));
        assert_eq!(item_flags(&menus, "Window", "Zoom"), (false, false));
        assert_eq!(
            item_flags(&menus, "Window", "Bring All to Front"),
            (false, false)
        );

        assert_eq!(
            item_flags(&menus, "Help", "Keyboard Shortcuts"),
            (false, true)
        );
        assert_eq!(
            item_flags(&menus, "Help", "Report an Issue"),
            (false, false)
        );
    }

    #[test]
    fn active_session_reflects_channel_history_and_layers() {
        let menus = menu_model(MenuSnapshot {
            logged_in: true,
            layers_open: true,
            can_upload: true,
            can_find: false,
            can_toggle_members: true,
            members_shown: true,
            fullscreen: true,
            can_go_back: true,
            can_go_forward: false,
            can_mute: true,
            can_deafen: true,
            updates_available: true,
            ..MenuSnapshot::default()
        });

        assert_eq!(
            item_flags(&menus, "Gravecord", "Settings…"),
            (false, false)
        );
        assert_eq!(
            item_flags(&menus, "Gravecord", "Check for Updates…"),
            (false, false)
        );
        assert_eq!(item_flags(&menus, "File", "Upload a File…"), (false, false));
        assert_eq!(item_flags(&menus, "Edit", "Find"), (false, true));
        assert_eq!(
            item_flags(&menus, "View", "Hide Member List"),
            (false, false)
        );
        assert_eq!(
            item_flags(&menus, "View", "Exit Full Screen"),
            (false, false)
        );
        assert_eq!(item_flags(&menus, "Go", "Quick Switcher"), (false, true));
        assert_eq!(item_flags(&menus, "Go", "Inbox"), (false, true));
        assert_eq!(item_flags(&menus, "Go", "Back"), (false, false));
        assert_eq!(item_flags(&menus, "Go", "Forward"), (false, true));
        assert_eq!(item_flags(&menus, "Go", "Direct Messages"), (false, false));
        assert_eq!(
            item_flags(&menus, "Help", "Keyboard Shortcuts"),
            (false, false)
        );
    }

    #[test]
    fn liquid_glass_visibility_check_and_disablement() {
        let unsupported = menu_model(MenuSnapshot {
            glass_supported: false,
            glass_enabled: true,
            ..MenuSnapshot::default()
        });
        assert!(!has_item(&unsupported, "View", "Liquid Glass"));

        let enabled = menu_model(MenuSnapshot {
            glass_supported: true,
            glass_enabled: true,
            glass_disabled: false,
            ..MenuSnapshot::default()
        });
        assert_eq!(
            item_flags(&enabled, "View", "Liquid Glass"),
            (true, false)
        );

        let reduced = menu_model(MenuSnapshot {
            glass_supported: true,
            glass_enabled: true,
            glass_disabled: true,
            ..MenuSnapshot::default()
        });
        assert_eq!(item_flags(&reduced, "View", "Liquid Glass"), (true, true));
    }

    #[test]
    fn voice_menu_tracks_call_mute_deafen_camera_and_screen_share() {
        let idle = menu_model(MenuSnapshot {
            logged_in: true,
            can_mute: true,
            can_deafen: true,
            muted: false,
            deafened: true,
            in_call: false,
            camera_on: true,
            streaming: true,
            ..MenuSnapshot::default()
        });
        assert_eq!(item_flags(&idle, "Voice", "Mute"), (false, false));
        assert_eq!(item_flags(&idle, "Voice", "Deafen"), (true, false));
        assert_eq!(
            item_flags(&idle, "Voice", "Turn On Camera"),
            (false, true)
        );
        assert_eq!(
            item_flags(&idle, "Voice", "Share Your Screen…"),
            (false, true)
        );
        assert_eq!(item_flags(&idle, "Voice", "Disconnect"), (false, true));

        let in_call = menu_model(MenuSnapshot {
            logged_in: true,
            in_call: true,
            can_mute: false,
            muted: true,
            can_deafen: false,
            deafened: true,
            camera_on: true,
            streaming: true,
            ..MenuSnapshot::default()
        });
        assert_eq!(item_flags(&in_call, "Voice", "Mute"), (true, true));
        assert_eq!(item_flags(&in_call, "Voice", "Deafen"), (true, true));
        assert_eq!(
            item_flags(&in_call, "Voice", "Turn Off Camera"),
            (false, false)
        );
        assert_eq!(
            item_flags(&in_call, "Voice", "Stop Sharing"),
            (false, false)
        );
        assert_eq!(item_flags(&in_call, "Voice", "Disconnect"), (false, false));
    }
}
