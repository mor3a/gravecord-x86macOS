//! The right-click menus as macOS's own menus while Liquid Glass is on (`native_menu.m` shows them). What is open stays
//! where the drawn menus keep it (`Root::context`, `Root::menu`), and a pick runs what the drawn row would run.

use super::Root;
use super::audio_menu::Side;
use super::context_menu::{Act, Entry, Row, SubRow, Target};
use super::menu::{Action, Anchor, Item, ReactionsConfirm, Submenu, SubmenuKind};
use base64::Engine as _;
use dc_state::Id;
use gpui::{App, Context, Pixels, Point, Window, px};
use serde_json::{Map, Value, json};
use std::ffi::{CString, c_char, c_int, c_void};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

unsafe extern "C" {
    fn gc_menu_show(
        view: *mut c_void,
        json: *const c_char,
        x: f64,
        y: f64,
        light: bool,
        callback: extern "C" fn(*mut c_void, c_int, i64, f64),
        context: *mut c_void,
    );
    fn gc_menu_cancel();
}

/// `GCMenuSlide` of `native_menu.m`; the other kind ends the menu.
const SLIDE: c_int = 0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Context,
    Message,
}

/// The menu macOS shows, or the one it leaves to the drawn menus.
#[derive(Default)]
pub(super) struct NativeMenu {
    kind: Option<Kind>,
    /// A row whose list only the drawn menu has was picked: this menu is drawn until it closes.
    drawn: bool,
    /// Tells the end of an earlier menu from this one's.
    serial: u64,
    picks: Vec<Pick>,
    slides: Vec<Slide>,
}

/// What a row does, by its id.
enum Pick {
    Row(Act, Target, bool),
    Sub(Act, Target, usize),
    Category(Target, usize),
    DrawnSub(Act),
    Message(Action, Id),
    DrawnMessage(SubmenuKind, Id),
    React(Id, String),
    MoreReactions(Id),
    Unreact(Id, String),
    Remind(Id, chrono::DateTime<chrono::Local>),
    RemindDone(Id),
    RemindCustom(Id),
    Urls(Vec<String>),
}

#[derive(Clone, Copy)]
enum Slide {
    User(Id, u32),
    Rtc(Side, u32),
}

enum Event {
    Slide(i64, f64),
    Done(i64, bool),
}

extern "C" fn on_event(context: *mut c_void, kind: c_int, item: i64, value: f64) {
    let sender = context.cast::<UnboundedSender<Event>>();
    // SAFETY: `context` is the box `present` leaked. The end comes last and once, and takes it back.
    unsafe {
        if kind == SLIDE {
            let _ = (*sender).send(Event::Slide(item, value));
        } else {
            let _ = Box::from_raw(sender).send(Event::Done(item, value != 0.));
        }
    }
}

/// The items of a menu as `native_menu.m` reads them, and what they do.
struct Builder<'a> {
    cx: &'a App,
    picks: Vec<Pick>,
    slides: Vec<Slide>,
}

/// One item before it is JSON.
struct Line(Map<String, Value>);

impl Line {
    fn set(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.0.insert(key.to_owned(), value.into());
        self
    }

    fn set_some(self, key: &str, value: Option<impl Into<Value>>) -> Self {
        match value {
            Some(value) => self.set(key, value),
            None => self,
        }
    }

    fn picture(self, picture: Option<Map<String, Value>>) -> Self {
        let mut line = self;
        line.0.extend(picture.unwrap_or_default());
        line
    }

    fn done(self) -> Value {
        Value::Object(self.0)
    }
}

fn separator() -> Value {
    json!({ "separator": true })
}

fn heading(text: &str) -> Value {
    json!({ "title": text, "heading": true })
}

/// The letter of a shortcut such as "Ctrl+X", which macOS shows and takes with Command.
fn key_of(shortcut: &str) -> Option<String> {
    let letter = shortcut.rsplit_once('+')?.1;
    (letter.chars().count() == 1).then(|| letter.to_lowercase())
}

impl Builder<'_> {
    fn line(&mut self, title: &str, pick: Pick) -> Line {
        self.picks.push(pick);
        Line(Map::new())
            .set("title", title)
            .set("id", self.picks.len() - 1)
    }

    fn parent(title: &str, children: Vec<Value>) -> Line {
        Line(Map::new()).set("title", title).set("children", children)
    }

    /// The source of an icon, for a template image.
    fn icon(&self, name: Option<&str>) -> Option<String> {
        let name = name.filter(|name| !name.is_empty())?;
        let bytes = self
            .cx
            .asset_source()
            .load(&format!("icons/{name}.svg"))
            .ok()??;
        String::from_utf8(bytes.into_owned()).ok()
    }

    fn slider(&mut self, title: &str, slide: Slide, value: u32, max: u32) -> Value {
        self.slides.push(slide);
        // Ids start at one: zero reads as no slider.
        json!({ "title": title, "slider": self.slides.len(), "value": value, "max": max })
    }
}

impl Root {
    fn native_menus() -> bool {
        use crate::window_frame::material;
        material::enabled() && material::supported() && !crate::storage::is_capture_run()
    }

    /// Whether macOS has the menu of `kind`, which is `open`. `None` when it is to be shown now.
    fn native_menu_state(&self, kind: Kind, open: bool) -> Option<bool> {
        let mut native = self.context.native.borrow_mut();
        if !open {
            if native.kind == Some(kind) {
                let shown = !native.drawn;
                native.kind = None;
                native.drawn = false;
                drop(native);
                if shown {
                    // SAFETY: takes nothing; rendering is on the main thread.
                    unsafe { gc_menu_cancel() };
                }
            }
            return Some(false);
        }
        if native.kind == Some(kind) {
            return Some(!native.drawn);
        }
        if !Self::native_menus() {
            return Some(false);
        }
        None
    }

    /// Whether macOS shows the open context menu, which it is asked to on the first call.
    pub(super) fn native_context_menu(&self, window: &Window, cx: &mut Context<Self>) -> bool {
        if let Some(shown) = self.native_menu_state(Kind::Context, self.context.open.is_some()) {
            return shown;
        }
        let Some(open) = self.context.open.as_ref() else {
            return false;
        };
        let target = open.target;
        let mut builder = Builder {
            cx,
            picks: Vec::new(),
            slides: Vec::new(),
        };
        let items: Vec<Value> = open
            .items
            .iter()
            .filter_map(|entry| match entry {
                Entry::Separator => Some(separator()),
                Entry::Heading(text) => Some(heading(text)),
                Entry::Row(row) => self.native_context_row(&mut builder, row, target),
            })
            .collect();
        let Builder { picks, slides, .. } = builder;
        self.present_native_menu(Kind::Context, items, picks, slides, open.at, window, cx)
    }

    fn native_context_row(
        &self,
        builder: &mut Builder,
        row: &Row,
        target: Target,
    ) -> Option<Value> {
        use super::menu_slider::amplitude_to_perceptual;
        let act = row.act;
        match act {
            Act::Volume => {
                let user = match target {
                    Target::User { user, .. } | Target::OverlayUser { user, .. } => user,
                    Target::Dm(channel) => self.dm_user(channel)?,
                    _ => return None,
                };
                let factor = self.context.mix.get(&user).map_or(1., |mix| mix.0);
                let top = super::plugin_hooks::user_volume_max();
                let value = amplitude_to_perceptual(factor, top);
                return Some(builder.slider(&row.label, Slide::User(user, top), value, top));
            }
            Act::InputVolume | Act::OutputVolume => {
                let prefs = dc_voice::prefs();
                let (side, gain, top) = if act == Act::InputVolume {
                    (Side::Input, prefs.input_gain(), 100)
                } else {
                    (Side::Output, prefs.output_gain(), 200)
                };
                let value = amplitude_to_perceptual(gain, top);
                return Some(builder.slider(&row.label, Slide::Rtc(side, top), value, top));
            }
            _ => {}
        }
        let icon = builder.icon(row.icon.or(row.trailing));
        let line = if row.caret && !row.disabled {
            let subs = self.context_sub_rows(act, target);
            if act == Act::Apps && matches!(target, Target::User { .. }) {
                builder.line(&format!("{}…", row.label), Pick::DrawnSub(act))
            } else if subs.is_empty() {
                Builder::parent(&row.label, Vec::new()).set("disabled", true)
            } else {
                let mut children = Vec::new();
                if act == Act::ServerSettings && matches!(target, Target::Guild(_)) {
                    // The row opens the settings by itself too, which a macOS row with a submenu cannot.
                    let own = builder.line(&row.label, Pick::Row(act, target, false));
                    children.extend([own.done(), separator()]);
                }
                for (index, sub) in subs.into_iter().enumerate() {
                    let divided = sub.divider_after;
                    children.push(self.native_context_sub(builder, act, target, index, sub));
                    if divided {
                        children.push(separator());
                    }
                }
                Builder::parent(&row.label, children)
            }
        } else {
            builder
                .line(&row.label, Pick::Row(act, target, row.check.is_some()))
                .set("disabled", row.disabled)
        };
        Some(
            line.set("on", row.check.or(row.status_dot).unwrap_or(false))
                .set("danger", row.danger)
                .set_some("subtitle", row.sub.clone())
                .set_some("key", row.shortcut.and_then(key_of))
                .set_some("svg", icon)
                .set_some("dot", row.role_dot.map(shown_role))
                .done(),
        )
    }

    fn native_context_sub(
        &self,
        builder: &mut Builder,
        act: Act,
        target: Target,
        index: usize,
        sub: SubRow,
    ) -> Value {
        let label = match sub.emoji_name.as_deref().filter(|name| !name.is_empty()) {
            Some(emoji) if sub.emoji_id.is_none() => format!("{emoji}  {}", sub.label),
            _ => sub.label,
        };
        let line = if sub.caret && act == Act::MoveTo {
            let children = self
                .category_rows(target)
                .into_iter()
                .enumerate()
                .map(|(index, row)| {
                    builder
                        .line(&row.label, Pick::Category(target, index))
                        .set("disabled", row.disabled)
                        .done()
                })
                .collect();
            Builder::parent(&label, children)
        } else {
            builder.line(&label, Pick::Sub(act, target, index))
        };
        let picture = sub
            .emoji_id
            .and_then(|id| self.native_picture(&format!("custom:{id}")));
        line.set("disabled", sub.disabled || sub.plain)
            .set("on", sub.on)
            .set_some("subtitle", sub.sub)
            .set_some("dot", sub.dot.map(shown_role))
            .picture(picture)
            .done()
    }

    /// Whether macOS shows the open message menu, which it is asked to on the first call.
    pub(super) fn native_message_menu(&self, window: &Window, cx: &mut Context<Self>) -> bool {
        if let Some(shown) = self.native_menu_state(Kind::Message, self.menu.is_some()) {
            return shown;
        }
        let Some(open) = self.menu else {
            return false;
        };
        let saved = self.saved_flags(open.message);
        let mut builder = Builder {
            cx,
            picks: Vec::new(),
            slides: Vec::new(),
        };
        let mut items = Vec::new();
        // The conditions of the drawn menu's quick reactions.
        if !saved.no_react
            && !open.search
            && self.menu_extra.selection.is_empty()
            && !saved.logged.is_some_and(|(deleted, _)| deleted)
        {
            let buttons: Vec<Value> = self
                .quick_reactions()
                .into_iter()
                .take(6)
                .map(|emoji| self.native_reaction(&mut builder, open.message, &emoji))
                .collect();
            if !buttons.is_empty() {
                items.extend([json!({ "buttons": buttons }), separator()]);
            }
        }
        for item in self.open_menu_items(open, saved) {
            items.push(match item {
                Item::Separator => separator(),
                Item::Entry(label, icon, run, _) => {
                    self.native_message_row(&mut builder, label, icon, run, open.message, false)
                }
                Item::Danger(label, icon, run) => {
                    self.native_message_row(&mut builder, label, icon, run, open.message, true)
                }
            });
        }
        let at = match open.anchor {
            Anchor::Pointer(at) => at,
            // Left of the button, as the drawn menu.
            Anchor::MoreButton(at) => gpui::point(at.x - px(230.), at.y),
        };
        let Builder { picks, slides, .. } = builder;
        self.present_native_menu(Kind::Message, items, picks, slides, at, window, cx)
    }

    /// An emoji to react with: its character, or the picture of a server's own.
    fn native_reaction(
        &self,
        builder: &mut Builder,
        message: Id,
        emoji: &super::menu::QuickReaction,
    ) -> Value {
        let name = format!(":{}:", emoji.short_name());
        let line = |title: &str, builder: &mut Builder| {
            builder
                .line(title, Pick::React(message, emoji.route()))
                .set("label", name.as_str())
        };
        match emoji {
            super::menu::QuickReaction::Unicode(known) => line(known.surrogates, builder).done(),
            super::menu::QuickReaction::Custom { .. } => {
                match self.native_picture(&emoji.image_key()) {
                    Some(picture) => line("", builder).picture(Some(picture)).done(),
                    None => line(&name.chars().skip(1).take(2).collect::<String>(), builder).done(),
                }
            }
        }
    }

    fn native_message_row(
        &self,
        builder: &mut Builder,
        label: &'static str,
        icon: &str,
        run: Action,
        message: Id,
        danger: bool,
    ) -> Value {
        use crate::plugins::replace_google_search::{SearchMenuMode, search_url};
        let mut title = super::menu::message_row_label(label, run).to_owned();
        let search = super::plugin_hooks::replace_google_search::menu_mode();
        if run == Action::SearchGoogle
            && let Some(SearchMenuMode::Direct { label, .. }) = &search
        {
            title.clone_from(label);
        }
        let svg = builder.icon(Some(icon));
        let line = match run {
            Action::AddReaction => {
                let mut children: Vec<Value> = self
                    .priority_reactions()
                    .into_iter()
                    .take(12)
                    .map(|emoji| self.native_reaction_row(builder, message, &emoji))
                    .collect();
                let more = builder.icon(Some("menu_view_reactions"));
                children.push(separator());
                children.push(
                    builder
                        .line(dc_intl::tr("View More"), Pick::MoreReactions(message))
                        .set_some("svg", more)
                        .done(),
                );
                Builder::parent(&title, children)
            }
            Action::Reminder => {
                let children = self.native_reminder_rows(builder, message);
                Builder::parent(&title, children)
            }
            Action::RemoveReactions => {
                let children = self.native_unreact_rows(builder, message);
                Builder::parent(&title, children)
            }
            Action::SearchImage => {
                let url = match self.menu_extra.hit.as_ref() {
                    Some(super::menu::Hit::Media { url, .. }) => url.clone(),
                    _ => String::new(),
                };
                let engines = super::plugin_hooks::IMAGE_SEARCH_ENGINES;
                let all: Vec<String> = (0..engines.len())
                    .map(|index| super::plugin_hooks::image_search_url(index, &url))
                    .collect();
                let mut children: Vec<Value> = engines
                    .iter()
                    .zip(&all)
                    .map(|((name, _), url)| {
                        builder.line(name, Pick::Urls(vec![url.clone()])).done()
                    })
                    .collect();
                let every = super::plugin_hooks::IMAGE_SEARCH_ALL;
                children.push(builder.line(every, Pick::Urls(all)).done());
                Builder::parent(&title, children)
            }
            Action::PluginReplaceGoogleSearch => {
                let engines = match search {
                    Some(SearchMenuMode::Submenu(engines)) => engines,
                    _ => Vec::new(),
                };
                let children = engines
                    .into_iter()
                    .map(|(name, prefix)| {
                        let url = search_url(&prefix, &self.menu_extra.selection);
                        builder.line(&name, Pick::Urls(vec![url])).done()
                    })
                    .collect();
                Builder::parent(&title, children)
            }
            Action::Apps => builder.line(
                &format!("{title}…"),
                Pick::DrawnMessage(SubmenuKind::Apps, message),
            ),
            Action::PluginMessageLogger => builder.line(
                &format!("{title}…"),
                Pick::DrawnMessage(SubmenuKind::MessageLogger, message),
            ),
            _ => builder.line(&title, Pick::Message(run, message)),
        };
        let on = run == Action::VideoStats
            && self
                .menu_video_src()
                .is_some_and(|src| self.video_hub.borrow().stats_on(&src));
        line.set("danger", danger)
            .set("on", on)
            .set_some("key", (run == Action::CopySelection).then_some("c"))
            .set_some("svg", svg)
            .done()
    }

    fn native_reaction_row(
        &self,
        builder: &mut Builder,
        message: Id,
        emoji: &super::menu::QuickReaction,
    ) -> Value {
        let name = format!(":{}:", emoji.short_name());
        let (title, picture) = match emoji {
            super::menu::QuickReaction::Unicode(known) => {
                (format!("{}  {name}", known.surrogates), None)
            }
            super::menu::QuickReaction::Custom { .. } => {
                (name, self.native_picture(&emoji.image_key()))
            }
        };
        builder
            .line(&title, Pick::React(message, emoji.route()))
            .picture(picture)
            .done()
    }

    /// The rows of `Root::reminder_rows`.
    fn native_reminder_rows(&self, builder: &mut Builder, message: Id) -> Vec<Value> {
        let now = chrono::Local::now();
        let due = self
            .menu_channel(message)
            .and_then(|channel| self.saved_state(channel, message).flatten())
            .and_then(|due| chrono::DateTime::parse_from_rfc3339(&due).ok());
        let mut rows = Vec::new();
        if let Some(due) = due {
            let left = due.timestamp_millis() - now.timestamp_millis();
            let time = super::saved::humanize(left);
            rows.push(heading(&if left >= 0 {
                dc_intl::t!("H4gnX9", duration = time)
            } else {
                dc_intl::t!("Uq7Y+7", duration = time)
            }));
            let done = dc_intl::tr("Mark Complete");
            rows.push(builder.line(done, Pick::RemindDone(message)).done());
            rows.push(heading(dc_intl::tr("Edit Reminder")));
        } else {
            rows.push(heading(dc_intl::tr("Remind Me")));
        }
        for (text, time) in super::saved::reminder_choices(now) {
            rows.push(builder.line(text, Pick::Remind(message, time)).done());
        }
        let custom = dc_intl::tr("Custom...");
        rows.push(builder.line(custom, Pick::RemindCustom(message)).done());
        rows
    }

    /// The rows of `Root::remove_reaction_rows`.
    fn native_unreact_rows(&self, builder: &mut Builder, message: Id) -> Vec<Value> {
        let Some(known) = self.menu_message(message) else {
            return Vec::new();
        };
        let mut seen: Vec<String> = Vec::new();
        let mut rows = Vec::new();
        for reaction in &known.reactions {
            let route = super::reaction_route_name(reaction);
            if seen.contains(&route) {
                continue;
            }
            seen.push(route.clone());
            let (title, picture) = match reaction.emoji_id {
                Some(id) => (
                    format!(":{}:", reaction.name),
                    self.native_picture(&format!("emoji-id:{id}")),
                ),
                None => (reaction.name.clone(), None),
            };
            rows.push(
                builder
                    .line(&title, Pick::Unreact(message, route))
                    .picture(picture)
                    .done(),
            );
        }
        rows
    }

    /// A loaded picture, as its file.
    fn native_picture(&self, key: &str) -> Option<Map<String, Value>> {
        let picture = self.images.get(key)?;
        let file = base64::engine::general_purpose::STANDARD.encode(picture.bytes());
        Some(Map::from_iter([("file".to_owned(), file.into())]))
    }

    #[allow(clippy::too_many_arguments)]
    fn present_native_menu(
        &self,
        kind: Kind,
        items: Vec<Value>,
        picks: Vec<Pick>,
        slides: Vec<Slide>,
        at: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let Ok(handle) = HasWindowHandle::window_handle(window) else {
            return false;
        };
        let RawWindowHandle::AppKit(view) = handle.as_raw() else {
            return false;
        };
        // JSON has no zero bytes: they are escaped.
        let Ok(text) = CString::new(Value::Array(items).to_string()) else {
            return false;
        };
        let serial = {
            let mut native = self.context.native.borrow_mut();
            let serial = native.serial + 1;
            *native = NativeMenu {
                kind: Some(kind),
                drawn: false,
                serial,
                picks,
                slides,
            };
            serial
        };
        let (sender, mut events) = unbounded_channel();
        let zoom = window.ui_zoom();
        // SAFETY: the view is the window's and AppKit retains it for the call; the text is copied before it returns; the
        // box is taken back at the menu's end.
        unsafe {
            gc_menu_show(
                view.ns_view.as_ptr(),
                text.as_ptr(),
                f64::from(f32::from(at.x) * zoom),
                f64::from(f32::from(at.y) * zoom),
                super::theme_interactions::light_palette(),
                on_event,
                Box::into_raw(Box::new(sender)).cast(),
            );
        }
        let window = window.window_handle();
        cx.spawn(async move |root, cx| {
            while let Some(event) = events.recv().await {
                let _ = window.update(cx, |_, window, cx| {
                    let _ = root.update(cx, |root, cx| {
                        root.native_menu_event(kind, serial, event, window, cx);
                    });
                });
            }
        })
        .detach();
        true
    }

    fn native_menu_event(
        &mut self,
        kind: Kind,
        serial: u64,
        event: Event,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use super::menu_slider::perceptual_to_amplitude;
        let mut native = self.context.native.borrow_mut();
        if native.serial != serial || native.kind != Some(kind) {
            return;
        }
        let (item, shift) = match event {
            Event::Slide(item, value) => {
                let slide = usize::try_from(item - 1)
                    .ok()
                    .and_then(|index| native.slides.get(index).copied());
                drop(native);
                let value = value.round().max(0.) as u32;
                match slide {
                    Some(Slide::User(user, top)) => {
                        let muted = self.context.mix.get(&user).is_some_and(|mix| mix.1);
                        self.set_user_mix(user, perceptual_to_amplitude(value, top), muted);
                    }
                    Some(Slide::Rtc(side, top)) => {
                        super::audio_menu::store_gain(side, perceptual_to_amplitude(value, top));
                    }
                    None => return,
                }
                cx.notify();
                return;
            }
            Event::Done(item, shift) => (item, shift),
        };
        native.kind = None;
        let picks = std::mem::take(&mut native.picks);
        native.slides.clear();
        drop(native);
        let pick = usize::try_from(item)
            .ok()
            .and_then(|index| picks.into_iter().nth(index));
        match pick {
            Some(pick) => self.run_native_pick(pick, shift, window, cx),
            None => match kind {
                Kind::Context => self.close_context_menu(cx),
                Kind::Message => self.close_message_menu(),
            },
        }
        cx.notify();
    }

    fn close_message_menu(&mut self) {
        self.submenu = None;
        self.menu = None;
    }

    /// Leaves the open menu of `kind` to the drawn ones.
    fn draw_native_menu(&mut self, kind: Kind) {
        let mut native = self.context.native.borrow_mut();
        native.kind = Some(kind);
        native.drawn = true;
    }

    fn run_native_pick(
        &mut self,
        pick: Pick,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        /// The size of a drawn row, for a list that hangs off one.
        const ROW: gpui::Size<Pixels> = gpui::Size {
            width: px(222.),
            height: px(36.),
        };
        match pick {
            Pick::Row(act, target, check) => {
                // As the drawn rows: a box runs in its menu, any other row closes it first.
                if check {
                    self.run_context(act, target, window, cx);
                    self.close_context_menu(cx);
                } else {
                    self.close_context_menu(cx);
                    self.run_context(act, target, window, cx);
                }
            }
            Pick::Sub(act, target, index) => {
                self.run_context_sub(act, target, index, cx);
                self.close_context_menu(cx);
            }
            Pick::Category(target, index) => {
                self.run_category_move(target, index);
                self.close_context_menu(cx);
            }
            Pick::DrawnSub(act) => {
                if let Some(open) = self.context.open.as_mut() {
                    open.sub = Some((act, gpui::Bounds::new(open.at, ROW)));
                    self.draw_native_menu(Kind::Context);
                }
            }
            Pick::DrawnMessage(kind, message) => {
                if let Some(open) = self.menu {
                    let (Anchor::Pointer(at) | Anchor::MoreButton(at)) = open.anchor;
                    if kind == SubmenuKind::Apps {
                        self.request_command_index();
                    }
                    self.submenu = Some(Submenu {
                        kind,
                        message,
                        row: gpui::Bounds::new(at, ROW),
                    });
                    self.draw_native_menu(Kind::Message);
                }
            }
            Pick::Message(run, message) => {
                self.submenu = None;
                if shift
                    && matches!(
                        run,
                        Action::Delete | Action::Pin | Action::RemoveAllReactions
                    )
                {
                    self.run_unconfirmed(run, message, cx);
                } else if run == Action::VideoStats {
                    self.toggle_menu_video_stats();
                    self.menu = None;
                } else {
                    self.run_action(run, message, window, cx);
                }
            }
            Pick::React(message, route) => {
                self.submenu = None;
                self.react_from_menu(message, &route, cx);
            }
            Pick::MoreReactions(message) => {
                let at = self.menu.map(|open| match open.anchor {
                    Anchor::Pointer(at) | Anchor::MoreButton(at) => at,
                });
                let channel = self.menu_channel(message);
                self.close_message_menu();
                if let (Some(at), Some(channel)) = (at, channel) {
                    let target = super::picker::Target::Reaction { channel, message };
                    self.open_picker(target, at, window, cx);
                }
            }
            Pick::Unreact(message, route) => {
                let channel = self.menu_channel(message);
                self.close_message_menu();
                let Some(channel) = channel else {
                    return;
                };
                if shift {
                    self.remove_reactions(channel, message, Some(&route));
                } else {
                    self.menu_extra.reactions_confirm = Some(ReactionsConfirm {
                        channel,
                        message,
                        emoji: Some(route),
                    });
                }
            }
            Pick::Remind(message, _) | Pick::RemindDone(message) | Pick::RemindCustom(message) => {
                let channel = self.menu_channel(message);
                self.close_message_menu();
                let Some(channel) = channel else {
                    return;
                };
                match pick {
                    Pick::Remind(_, time) => self.set_reminder(channel, message, time, cx),
                    Pick::RemindDone(_) => self.complete_reminder(channel, message, cx),
                    _ => {
                        self.custom_reminder =
                            Some(super::reminder_modal::CustomReminder::new(channel, message));
                    }
                }
            }
            Pick::Urls(urls) => {
                self.close_message_menu();
                for url in urls {
                    cx.open_url(&url);
                }
            }
        }
    }
}

/// A role without a colour has the grey of the drawn dots.
fn shown_role(rgb: u32) -> u32 {
    if rgb == 0 { 0x99_aab5 } else { rgb }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shortcut_gives_its_letter() {
        assert_eq!(key_of("Ctrl+X").as_deref(), Some("x"));
        assert_eq!(key_of("Ctrl+Shift+V").as_deref(), Some("v"));
        assert_eq!(key_of("Delete"), None);
        assert_eq!(key_of("Ctrl+Enter"), None);
    }

    #[test]
    fn a_line_leaves_out_what_it_has_not() {
        let line = Line(Map::new())
            .set("title", "Copy")
            .set_some("subtitle", None::<String>)
            .set_some("key", Some("c"));
        assert_eq!(line.done(), json!({ "title": "Copy", "key": "c" }));
    }
}
