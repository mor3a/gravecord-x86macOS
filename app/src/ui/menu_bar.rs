//! Connects `Root` state and actions to the native macOS menu bar (`crate::menu_bar`).

use super::Root;
use crate::menu_bar::{MenuCommand, MenuSnapshot};
use gpui::{App, Context, Window};

impl Root {
    fn in_guild_member_chat(&self) -> bool {
        self.current_channel().is_some()
            && !self.voice_view_open()
            && self.new_thread.is_none()
            && !self.guild_guide_open
            && !self.guild_space_open
            && !self.channel_browser_open
            && !self.discover_active()
    }

    pub(super) fn menu_snapshot(&self, window: &Window) -> MenuSnapshot {
        let voice = self.tray_voice();
        let in_call = self.call.is_some();
        let in_group_dm = self.current_dm().is_some_and(|dm| dm.kind == 3);
        let in_guild_chat = self.in_guild_member_chat();
        let can_toggle_members = in_group_dm || in_guild_chat;
        let members_shown = if in_group_dm {
            self.group_members
        } else if in_guild_chat {
            self.show_members
        } else {
            false
        };
        let server_muted = in_call && (voice.server_mute || voice.suppressed);
        let server_deafened = in_call && voice.server_deaf;
        let layers_open = self.layers_open();
        let composer = self.composer_reachable();
        MenuSnapshot {
            logged_in: true,
            layers_open,
            can_upload: composer && self.can_pick_files(),
            can_find: composer && !layers_open,
            can_toggle_members,
            members_shown,
            fullscreen: window.is_fullscreen(),
            glass_supported: crate::window_frame::material::supported(),
            glass_enabled: crate::window_frame::material::enabled(),
            glass_disabled: crate::window_frame::reduce_transparency(),
            can_go_back: self.history.can_go_back(),
            can_go_forward: self.history.can_go_forward(),
            in_call,
            can_mute: !server_muted,
            muted: voice.self_mute || server_muted,
            can_deafen: !server_deafened,
            deafened: voice.self_deaf || server_deafened,
            camera_on: in_call && self.call.as_ref().is_some_and(|call| call.camera),
            streaming: in_call && self.own_stream().is_some(),
            updates_available: crate::updater::macos_available(),
        }
    }

    pub(crate) fn sync_menu_bar(&self, window: &Window, cx: &App) {
        crate::menu_bar::sync(cx, self.menu_snapshot(window));
    }

    pub(crate) fn run_menu_command(
        &mut self,
        command: MenuCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match command {
            MenuCommand::OpenSettings => {
                if self.settings.is_none() {
                    self.open_settings(cx);
                }
            }
            MenuCommand::NewMessage => {
                if self.guild.is_some() {
                    self.select_home(None);
                }
                self.open_group_dm_picker(window, cx);
            }
            MenuCommand::AddServer => self.open_add_server(window, cx),
            MenuCommand::UploadFile => {
                if self.composer_reachable() && self.can_pick_files() {
                    self.pick_files(cx);
                }
            }
            MenuCommand::FindInChannel => {
                if self.composer_reachable() && !self.layers_open() {
                    self.focus_search_in_channel(window, cx);
                }
            }
            MenuCommand::ToggleMemberList => {
                let in_group_dm = self.current_dm().is_some_and(|dm| dm.kind == 3);
                if in_group_dm || self.in_guild_member_chat() {
                    self.toggle_users(cx);
                }
            }
            MenuCommand::ZoomIn => {
                self.zoom_key("+", cx);
            }
            MenuCommand::ZoomOut => {
                self.zoom_key("-", cx);
            }
            MenuCommand::ZoomReset => {
                self.zoom_key("0", cx);
            }
            MenuCommand::QuickSwitcher => {
                if !self.layers_open() {
                    self.open_quick_switcher(window, cx);
                }
            }
            MenuCommand::NavigateBack => self.go_back(cx),
            MenuCommand::NavigateForward => self.go_forward(cx),
            MenuCommand::PreviousUnreadChannel => self.step_unread(-1, false, cx),
            MenuCommand::NextUnreadChannel => self.step_unread(1, false, cx),
            MenuCommand::ToggleInbox => {
                if !self.layers_open() {
                    self.toggle_inbox(cx);
                }
            }
            MenuCommand::DirectMessages => self.open_last_home(cx),
            MenuCommand::VoiceMute => {
                let voice = self.tray_voice();
                let blocked = self.call.is_some() && (voice.server_mute || voice.suppressed);
                if !blocked {
                    self.toggle_self_mute(cx);
                }
            }
            MenuCommand::VoiceDeafen => {
                let voice = self.tray_voice();
                let blocked = self.call.is_some() && voice.server_deaf;
                if !blocked {
                    self.toggle_self_deaf(cx);
                }
            }
            MenuCommand::VoiceCamera => {
                if self.call.is_some() {
                    self.voice_camera_clicked(cx);
                }
            }
            MenuCommand::VoiceShareScreen => {
                if self.call.is_some() {
                    self.voice_screen_clicked(cx);
                }
            }
            MenuCommand::VoiceDisconnect => {
                if self.call.is_some() {
                    self.disconnect_from_call(cx);
                }
            }
            MenuCommand::KeyboardShortcuts => self.toggle_keyboard_help(cx),
        }
    }
}
