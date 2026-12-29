//! Interactions from the active floating-panel stylesheet. Keep the
//! pointer target still and move only the visible list item inside it.
use super::motion::{self, Transitions as _};
use crate::window_frame::GlassLook;
use dc_themes::layout::{ThemeShell, ThemeTransition};
use gpui::{AnyElement, InteractiveElement, ParentElement as _, Rgba, Styled, div, px, rgba};
use std::hash::Hash;

fn timing(transition: ThemeTransition) -> motion::Css {
    let [x1, y1, x2, y2] = transition.curve;
    motion::css(transition.ms.into(), motion::Ease::Bezier(x1, y1, x2, y2)).full_motion()
}

pub(super) fn border<T: InteractiveElement>(panel: T, shell: ThemeShell) -> T {
    let Some(hover) = shell.border_hover else {
        return panel;
    };
    panel
        .hover(|style| style.border_color(rgba(hover)))
        .transition(
            motion::Props {
                border_color: true,
                ..Default::default()
            },
            timing(shell.border_transition),
        )
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
pub(super) enum Row {
    Channel,
    Thread,
    Member,
    Dm,
    Setting,
}

#[derive(Default)]
pub(super) struct Slide {
    pub offset: f32,
    dot: Option<f32>,
    key: Option<u64>,
}

impl Slide {
    pub fn unread_dot(&self) -> gpui::Div {
        let dot = div()
            .absolute()
            .top(px(13.))
            .h(px(8.))
            .bg(super::color("--interactive-text-active"));
        let dot_radius = super::theme_radii().xs_or(4.);
        match self.dot {
            Some(left) => dot.left(px(left)).w(px(8.)).rounded(px(dot_radius)),
            None => dot.left(px(1.)).w(px(4.)).rounded_r(px(dot_radius)),
        }
    }

    pub fn probe(&self) -> Option<AnyElement> {
        self.key.map(motion::hover_probe)
    }
}

pub(super) fn slide(row: Row, id: impl Hash) -> Slide {
    let Some(hover) = super::theme_layout().and_then(|theme| theme.shell.list_hover) else {
        return Slide::default();
    };
    let Some((margin, base)) = (match row {
        Row::Channel | Row::Thread => hover.channel.map(|margin| (margin, 0.)),
        Row::Member => hover.member.map(|margin| (margin, 8.)),
        Row::Dm => hover.dm.map(|margin| (margin, 8.)),
        Row::Setting => hover.setting.map(|margin| (margin, 0.)),
    }) else {
        return Slide::default();
    };
    // A zero-duration translation would still make the row jump when
    // reduced motion is on. Keep the themed dot at its resting position.
    let key = (!motion::reduced()).then(|| motion::key(&("panel-list", row, id)));
    let progress = key.map_or(0., |key| motion::hover_value(key, timing(hover.transition)));
    // The native thread row includes the four-pixel gutter that
    // Discord's nested wrapper puts before the thread's dot.
    let dot = if row == Row::Thread {
        hover
            .thread_unread
            .map(|[a, b]| [a + 4., b + 4.])
            .or(hover.unread)
    } else {
        hover.unread
    };
    Slide {
        offset: (margin - base).max(0.) * progress,
        dot: dot.map(|[from, to]| from + (to - from) * progress),
        key,
    }
}

pub(super) fn plugin_colors(id: &str, checked: bool) -> Option<(Rgba, Rgba)> {
    let palette = super::theme_layout()?.shell.plugin_switch?;
    let fade = motion::css(200., motion::Ease::Ease).full_motion();
    let progress = motion::value(
        motion::key(&("theme-plugin-toggle", id)),
        if checked { 1. } else { 0. },
        fade,
    );
    let mix = |[off, on]: [u32; 2]| motion::mix(rgba(off), rgba(on), progress);
    Some((mix(palette.track), mix(palette.thumb)))
}

#[derive(Clone, Copy)]
pub(super) enum Popup {
    Menu,
    Tooltip,
    Picker,
    Autocomplete,
    Inbox,
    Toolbar,
    Suggestions,
}

pub(super) struct Surface {
    pub fill: Rgba,
    blur: f32,
    glass: bool,
}

impl Popup {
    /// What the popup is painted with instead of its token: Liquid Glass while it is on, else the theme's own fill.
    pub fn surface(self) -> Option<Surface> {
        let themed = self.themed();
        // A tooltip and the bar over a hovered message come and go under the moving pointer; they stay plain.
        let token = match self {
            Self::Tooltip | Self::Toolbar => return themed,
            Self::Menu => "--background-surface-higher",
            Self::Picker | Self::Autocomplete | Self::Inbox | Self::Suggestions => {
                "--background-surface-high"
            }
        };
        let fill = themed
            .as_ref()
            .map_or_else(|| super::color(token), |themed| themed.fill);
        glass_fill(fill)
            .map(|fill| Surface {
                fill,
                blur: 0.,
                glass: true,
            })
            .or(themed)
    }

    fn themed(self) -> Option<Surface> {
        let panels = super::theme_layout()?.shell.popups?;
        let fill = match self {
            Self::Menu => panels.menu,
            Self::Tooltip => panels.tooltip,
            Self::Picker => panels.picker,
            Self::Autocomplete => panels.autocomplete,
            Self::Inbox => panels.inbox,
            Self::Toolbar => panels.toolbar,
            Self::Suggestions => panels.suggestions,
        }?;
        Some(Surface {
            fill: super::with_saturation(rgba(fill)),
            blur: panels.blur_px,
            glass: false,
        })
    }
}

/// How much of a surface's own colour stays over the glass, so that text keeps its contrast over any background.
/// AppKit's glass already dims itself for that, so a little is enough.
const GLASS_TINT: f32 = 0.12;

/// How much of a button's own colour stays over its glass.
const BUTTON_TINT: f32 = 0.62;

/// The colour over grey glass in the chosen look, the same for glass of every size.
fn tone() -> Rgba {
    let light = light_palette();
    let look = crate::window_frame::material::look();
    let resting = crate::window_frame::material::resting();
    with_focus(
        &("glass-tone", look as u8, light),
        if resting {
            resting_tint(look, light)
        } else {
            look_tone(look, light)
        },
    )
}

/// `fill`, moving there from what it was as the window gets or loses the focus.
fn with_focus<K: std::hash::Hash>(name: &K, fill: Rgba) -> Rgba {
    motion::color(motion::key(name), fill, motion::css(200., motion::Ease::EaseOut))
}

/// The tone in a window without the focus: matter, so that nothing behind the glass asks for attention, but still glass.
/// Never clearer than with the focus.
fn resting_tint(look: GlassLook, light: bool) -> Rgba {
    Rgba {
        a: if look == GlassLook::Opaque { 0.8 } else { 0.68 },
        ..resting_tone(light)
    }
}

/// What brings the glass of each look to one tone, a little lighter than the chat, and how much of what lies behind stays
/// visible through it. In a window with the focus AppKit's regular glass is 36 of 255 over the dark chat and 250 over the
/// light one, its clear glass 45 and 253. Without the focus it blurs more and has another tone.
fn look_tone(look: GlassLook, light: bool) -> Rgba {
    rgba(match (look, light) {
        // Measured on NSGlassEffectView: clear glass brightens at each stacked level, so dark
        // the same tint would make the clear looks greyer. All panels end a little lighter than the chat.
        (GlassLook::Clear, false) => 0x26272b58,
        (GlassLook::SemiClear, false) => 0x34353aa7,
        (GlassLook::Standard, false) => 0xc8ccd826,
        (GlassLook::Opaque, false) => 0x4f505685,
        (GlassLook::Clear, true) => 0x0000000f,
        (GlassLook::SemiClear, true) => 0xe1e1e38c,
        (GlassLook::Standard, true) => 0x0000000d,
        (GlassLook::Opaque, true) => 0xe0e0e185,
    })
}

/// The tone itself.
fn resting_tone(light: bool) -> Rgba {
    rgba(if light { 0xededeeff } else { 0x3c3d42ff })
}

/// The corners of a window of glass over the chat, such as the emoji picker.
pub(super) const PANE_RADIUS: f32 = 28.;

/// The fill of a control on a pane of glass. A pane is the only glass; what lies on it is a plain, soft shape.
pub(super) fn pane_fill() -> Rgba {
    rgba(if light_palette() {
        0x00000010
    } else {
        0xffffff12
    })
}

/// `fill` where there is no Liquid Glass, else nothing, so that the pane below shows.
pub(super) fn off_pane(fill: Rgba) -> Rgba {
    if shell_glass() {
        gpui::transparent_black().into()
    } else {
        fill
    }
}

/// A control on a pane of glass, with corners of `radius`.
pub(super) fn on_pane<T: Styled>(element: T, radius: f32) -> T {
    if shell_glass() {
        element
            .rounded(px(radius))
            .border_color(gpui::transparent_black())
            .bg(pane_fill())
    } else {
        element
    }
}

/// The corners of a bar that has grown over more than one line.
const BAR_RADIUS: f32 = 24.;

/// Whether the palette is one with dark text.
pub(super) fn light_palette() -> bool {
    let palette = rgba(super::theme().color("--background-base-lowest"));
    0.299 * palette.r + 0.587 * palette.g + 0.114 * palette.b > 0.5
}

/// Whether the account panel, the message box and the buttons are Liquid Glass, the first two floating over the lists
/// and the messages. A theme that paints the window itself keeps its own surfaces.
pub(super) fn shell_glass() -> bool {
    crate::window_frame::material::ready(light_palette())
        && super::settings::client_theme::active().is_none()
        && !crate::themes::has_backdrop()
        && crate::themes::active_window_fill(super::theme()).is_none()
        && super::theme_layout().is_none()
}

/// The corners of a bar `height` tall: the ends of a capsule, as Apple's floating bars have them, until it holds more
/// than one line.
fn bar_radius(height: f32) -> f32 {
    if height > 70. { BAR_RADIUS } else { height / 2. }
}

/// Liquid Glass in place of the background of a bar `height` tall that floats over content.
pub(super) fn bar_glass<T: Styled>(element: T, height: f32) -> T {
    if shell_glass() {
        element.rounded(px(bar_radius(height))).bg(tone()).glass()
    } else {
        element
    }
}

/// The corners of a panel of glass that holds a list, and the room between it and the edges of the window.
pub(super) const PANEL_RADIUS: f32 = 20.;
pub(super) const PANEL_GAP: f32 = 8.;
/// The room above it. The title bar over the panels has room of its own.
pub(super) const PANEL_TOP: f32 = 4.;

/// The surface of a panel that holds a list, in the tone of the glass that floats over it. Nothing lies behind a panel, so
/// it is not glass: that would look the same, and the bars over it could not bend what the panel holds.
pub(super) fn panel_surface<T: Styled>(element: T) -> T {
    if !shell_glass() {
        return element;
    }
    element
        .rounded(px(PANEL_RADIUS))
        .bg(resting_tone(light_palette()))
        .shadow(vec![panel_rim()])
}

fn panel_rim() -> gpui::BoxShadow {
    rim(rgba(if light_palette() { 0x00000014 } else { 0x565863ff }))
}

/// The line that AppKit draws around its glass.
fn rim(color: Rgba) -> gpui::BoxShadow {
    gpui::BoxShadow {
        color: color.into(),
        offset: gpui::point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(1.),
        inset: true,
    }
}

/// [`bar_glass`] for a bar over panels, which have to end there with [`panel_fade`]. Without the focus all glass is
/// matter, and in one tone the bar would be lost on them.
pub(super) fn card_glass<T: Styled>(element: T, height: f32) -> T {
    let element = bar_glass(element, height);
    if !shell_glass() {
        return element;
    }
    let light = light_palette();
    let look = crate::window_frame::material::look();
    let fill = if crate::window_frame::material::resting() {
        rgba(if light { 0xfafafbb0 } else { 0x46474cb0 })
    } else {
        look_tone(look, light)
    };
    element.bg(with_focus(&("glass-card", look as u8, light), fill))
}

/// What lies behind a floating bar `height` tall that starts `inset` from the top or the bottom of its panel: whole up to
/// the edge of the bar that it comes to, and gone in the `ground` at its far edge. The same at both ends.
pub(super) fn bar_fade(height: f32, inset: f32, top: bool, ground: Rgba) -> gpui::Div {
    let whole = height + inset;
    let fade = div()
        .absolute()
        .left_0()
        .right_0()
        .h(px(whole))
        .bg(gpui::linear_gradient(
            if top { 0. } else { 180. },
            gpui::linear_color_stop(Rgba { a: 0., ..ground }, 0.),
            gpui::linear_color_stop(ground, height / whole),
        ));
    if top { fade.top_0() } else { fade.bottom_0() }
}

/// The length over which a list fades out where no bar floats over it.
const EDGE_FADE: f32 = 28.;

/// How much of [`EDGE_FADE`] shows for a list moved by `scrolled`: nothing at rest, where it would dim the first row.
pub(super) fn edge_fade_strength(scrolled: f32) -> f32 {
    (scrolled / EDGE_FADE).clamp(0., 1.)
}

/// Fades out a list on a [`panel_surface`] below something that stays where it is.
pub(super) fn edge_fade(strength: f32) -> gpui::Div {
    bar_fade(EDGE_FADE, 0., true, resting_tone(light_palette())).opacity(strength)
}

/// [`bar_fade`] for the list on a [`panel_surface`], under a bar a gap from its end. Lay it over the list.
pub(super) fn panel_fade(height: f32, top: bool) -> gpui::Div {
    let fade = bar_fade(height, PANEL_GAP, top, resting_tone(light_palette()));
    panel_end(fade, height + PANEL_GAP, top)
}

/// The end of a panel whose list has no bar over it there.
pub(super) fn panel_edge(strength: f32, top: bool) -> gpui::Div {
    let fade = bar_fade(EDGE_FADE, 0., top, resting_tone(light_palette()));
    panel_end(fade.opacity(strength), EDGE_FADE, top)
}

/// One end of a panel over its list, with `fade` over the last `length`. Clipping knows no round corners, so the ground
/// covers what stands out of them, and the rim is drawn again. It keeps to the end of the panel: a cover of the whole
/// panel would lie over the glass within it, and lift all that comes after by a layer.
fn panel_end(fade: gpui::Div, length: f32, top: bool) -> gpui::Div {
    let end = div()
        .absolute()
        .left_0()
        .right_0()
        .h(px(length.max(PANEL_RADIUS)))
        .overflow_hidden()
        .child(fade)
        .children(corner_covers().into_iter().skip(if top { 0 } else { 2 }).take(2));
    let line = div()
        .absolute()
        .left_0()
        .right_0()
        .h(px(length + 3. * PANEL_RADIUS))
        .rounded(px(PANEL_RADIUS))
        .shadow(vec![panel_rim()]);
    if top {
        end.top_0().child(line.top_0())
    } else {
        end.bottom_0().child(line.bottom_0())
    }
}

/// The ground outside the round corners of a panel, over content that is clipped to its box only: the top two, then the
/// bottom two. Each is a part of a ring, whose hole is the corner.
pub(super) fn corner_covers() -> [gpui::Div; 4] {
    let ground = super::color("--background-base-lower");
    [(true, true), (true, false), (false, true), (false, false)].map(|(top, left)| {
        let ring = div()
            .absolute()
            .size(px(4. * PANEL_RADIUS))
            .rounded(px(2. * PANEL_RADIUS))
            .border(px(PANEL_RADIUS))
            .border_color(ground);
        let ring = if top { ring.top(px(-PANEL_RADIUS)) } else { ring.bottom(px(-PANEL_RADIUS)) };
        let ring = if left { ring.left(px(-PANEL_RADIUS)) } else { ring.right(px(-PANEL_RADIUS)) };
        let corner = div().absolute().size(px(PANEL_RADIUS)).overflow_hidden().child(ring);
        let corner = if top { corner.top_0() } else { corner.bottom_0() };
        if left { corner.left_0() } else { corner.right_0() }
    })
}

/// A call as a panel among the others: the same gaps round it.
pub(super) fn call_frame<T: Styled>(call: T, below: f32) -> T {
    if shell_glass() {
        call.mt(px(PANEL_TOP)).mx(px(PANEL_GAP)).mb(px(below))
    } else {
        call
    }
}

/// The selected row of a panel, a capsule `height` tall. Paint it right after the panel, below the rows. It looks like
/// glass on the panel, and is plain for the same reason as the panel.
pub(super) fn selection_surface<T: Styled>(element: T, height: f32, pressed: bool) -> T {
    let (fill, line) = match (light_palette(), pressed) {
        (true, false) => (0x00000012, 0x0000001a),
        (true, true) => (0x0000001c, 0x00000024),
        (false, false) => (0x505156ff, 0x6c707aff),
        (false, true) => (0x5f6066ff, 0x858994ff),
    };
    element
        .rounded(px(height / 2.))
        .bg(rgba(fill))
        .shadow(vec![rim(rgba(line))])
}

/// The label of the section in view, which stays at the top of a list on a pane while the list moves under it.
pub(super) fn heading_glass<T: Styled>(element: T) -> T {
    if shell_glass() {
        bar_glass(element.h(px(28.)).px(px(8.)), 28.)
    } else {
        element
    }
}

/// The column of categories of a picker, 48px with its margin.
pub(super) fn rail_on_pane<T: Styled>(element: T) -> T {
    if shell_glass() {
        on_pane(element.w(px(40.)).h_auto().ml(px(8.)).mb(px(8.)), 20.)
    } else {
        element
    }
}

/// The line under a picker that names what is under the pointer, 48px with its margin.
pub(super) fn footer_on_pane<T: Styled>(element: T) -> T {
    if shell_glass() {
        on_pane(element.h(px(40.)).mx(px(8.)).mb(px(8.)).border_0(), 20.)
    } else {
        element
    }
}

/// The colour of a button over its glass; `fill` itself without glass.
pub(super) fn button_tint(fill: Rgba) -> Rgba {
    if !shell_glass() {
        return fill;
    }
    if is_grey(fill) {
        return tone();
    }
    Rgba {
        a: fill.a.min(BUTTON_TINT),
        ..fill
    }
}

fn is_grey(fill: Rgba) -> bool {
    let (low, high) = (
        fill.r.min(fill.g).min(fill.b),
        fill.r.max(fill.g).max(fill.b),
    );
    high - low < 0.15
}

/// The corners of something inside a bar of the call controls, which are capsules under Liquid Glass.
pub(super) fn control_radius(height: f32, plain: f32) -> f32 {
    if shell_glass() { height / 2. } else { plain }
}

/// Liquid Glass under a button whose background is `fill`, with the ends of a capsule.
pub(super) fn button_glass<T: Styled>(element: T, fill: Rgba) -> T {
    if shell_glass() {
        element.rounded_full().bg(button_tint(fill)).glass()
    } else {
        element
    }
}

/// The style of a button of glass while it is pressed: the glass shines, as that of Apple's own buttons.
pub(super) fn shine(pressed: gpui::StyleRefinement) -> gpui::StyleRefinement {
    if shell_glass() {
        pressed.glass_pressed()
    } else {
        pressed
    }
}

/// Liquid Glass under a button that holds only an icon.
pub(super) fn round_glass<T: Styled>(element: T) -> T {
    button_glass(element, super::color("--background-mod-subtle"))
}

/// The tint for glass in place of `fill`, or `None` while Liquid Glass is off. A window has glass of one kind, so a dark
/// panel in a light theme, or a light one in a dark theme, stays plain.
fn glass_fill(fill: Rgba) -> Option<Rgba> {
    let light = light_palette();
    if light != (0.299 * fill.r + 0.587 * fill.g + 0.114 * fill.b > 0.5) {
        return None;
    }
    crate::window_frame::material::ready(light).then(|| {
        if is_grey(fill) && shell_glass() {
            tone()
        } else {
            Rgba {
                a: fill.a.min(GLASS_TINT),
                ..fill
            }
        }
    })
}

/// Liquid Glass in place of the background `fill`, while it is on.
pub(super) fn glass<T: Styled>(element: T, fill: Rgba) -> T {
    match glass_fill(fill) {
        Some(tint) => element.bg(tint).glass(),
        None => element,
    }
}

/// Liquid Glass for a menu that no theme restyles.
pub(super) fn menu_glass<T: Styled>(element: T) -> T {
    glass(element, super::color("--background-surface-higher"))
}

impl Surface {
    pub fn paint<T: Styled>(&self, element: T) -> T {
        let tinted = element.bg(self.fill);
        if self.glass {
            return tinted.glass();
        }
        if self.fill.a >= 1. || self.blur <= 0. {
            tinted
        } else {
            tinted.backdrop_blur(px(self.blur))
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Selection {
    list: u64,
    row: u64,
    top: motion::Spring,
    bottom: motion::Spring,
}

fn capsule(top: f32, bottom: f32, height: f32) -> (f32, f32) {
    let span = (bottom - top).max(1.);
    (span, ((span - height).max(0.) * 0.1).min(5.))
}

/// How long a press lights the selection capsule. AppKit's side keeps the light for a moment more (`PRESS_HELD`).
const SELECTION_SHINE_MS: f64 = 120.;

/// Whether a row press recorded at `pressed_at` (ms) is still shining at `now` (ms).
fn selection_shining(pressed_at: Option<f64>, now: f64, reduced: bool) -> bool {
    if reduced {
        return false;
    }
    pressed_at.is_some_and(|start| {
        let elapsed = now - start;
        elapsed >= 0. && elapsed < SELECTION_SHINE_MS
    })
}

fn edge(k: f64) -> motion::SpringConfig {
    motion::SpringConfig::new(k, 1.6 * k.sqrt())
}

impl super::Root {
    pub(super) fn list_selection(
        &self,
        target: Option<(u64, f32, f32, f32, f32)>,
    ) -> Option<gpui::Div> {
        let previous = self.glass_selection.take();
        let (row, y, height, left, width) = target.filter(|_| shell_glass())?;
        let list = if self.in_favorites() {
            motion::key("favorites")
        } else if self.discover_active() {
            motion::key("discover")
        } else {
            motion::key(&self.guild)
        };
        let now = motion::now();
        let top = f64::from(y + 1.);
        let bottom = top + f64::from(height - 2.);
        // The click selects a row a moment after the press, so the light starts anew and travels with the glass.
        if previous.is_some_and(|old| old.list == list && old.row != row)
            && self.glass_selection_press.get().is_some_and(|at| now - at < 1000.)
        {
            self.glass_selection_press.set(Some(now));
        }
        let mut state = previous
            .filter(|old| {
                old.list == list && !motion::reduced()
                    && (old.row != row || (old.top.target() == top && old.bottom.target() == bottom))
            })
            .unwrap_or_else(|| Selection {
                list,
                row,
                top: motion::Spring::new(edge(250.), top, now),
                bottom: motion::Spring::new(edge(520.), bottom, now),
            });
        state.row = row;
        state.top.step_to(now);
        state.bottom.step_to(now);
        let down = top > state.top.position();
        state.top.config = edge(if down { 250. } else { 520. });
        state.bottom.config = edge(if down { 520. } else { 250. });
        state.top.retarget(top, now);
        state.bottom.retarget(bottom, now);
        let pressed = selection_shining(self.glass_selection_press.get(), now, motion::reduced());
        if pressed || !state.top.is_done() || !state.bottom.is_done() {
            motion::keep_animating();
        }
        self.glass_selection.set(Some(state));
        let y = state.top.position() as f32;
        let (span, inset) = capsule(y, state.bottom.position() as f32, height - 2.);
        Some(selection_surface(
            div().absolute().top(px(y)).left(px(left + inset))
                .w(px(width - 2. * inset)).h(px(span)),
            span.min(46.),
            pressed,
        ))
    }
}

pub(super) fn account_divider<T: Styled + gpui::ParentElement>(row: T) -> T {
    if !shell_glass() {
        return row;
    }
    row.relative().border_color(gpui::transparent_black()).child(
        div().absolute().left(px(12.)).right(px(12.)).bottom_0().h(px(1.))
            .bg(super::color("--background-mod-subtle")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_glass_looks_share_one_tone_and_differ_in_what_they_let_through() {
        // Measured on NSGlassEffectView over the chat ground (50,51,57) and its opposite:
        // dark raw clear glass green is 89 and raw regular glass 48 under the tint.
        for (light, regular, clear) in [
            (false, [48., 89.], [89., 254.]),
            (true, [250., 173.], [253., 19.]),
        ] {
            let mut chats = [0.0f32; 4];
            let mut through = [0.0f32; 4];
            for (idx, look) in GlassLook::ALL.into_iter().enumerate() {
                let tint = look_tone(look, light);
                let glass = if look.is_clear() { clear } else { regular };
                let [chat, other] =
                    glass.map(|glass: f32| tint.g * tint.a * 255. + glass * (1. - tint.a));
                chats[idx] = chat;
                if light {
                    let resting = resting_tone(light).g * 255.;
                    assert!(
                        (chat - resting).abs() < 2.5,
                        "{look:?} light={light}: {chat}"
                    );
                }
                through[idx] = (other - chat).abs();
            }
            if !light {
                // Dark looks land within 8/255 of each other (panels measure 74..78 on hardware, the chat 67).
                let min = chats.iter().copied().fold(f32::INFINITY, f32::min);
                let max = chats.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                assert!(max - min < 8.0, "dark looks diverged: {chats:?}");
            }
            assert!(through.is_sorted_by(|a, b| a > b), "light={light}: {through:?}");
        }
    }

    #[test]
    fn glass_without_the_focus_is_matter_but_still_glass() {
        for light in [false, true] {
            for look in GlassLook::ALL {
                let resting = resting_tint(look, light);
                assert!(resting.a >= look_tone(look, light).a && resting.a < 1.);
            }
        }
    }

    #[test]
    fn selection_narrows_only_while_stretched_and_stops_at_five_pixels() {
        assert_eq!(capsule(10., 42., 32.), (32., 0.));
        assert_eq!(capsule(10., 62., 32.), (52., 2.));
        assert_eq!(capsule(-20., 112., 32.), (132., 5.));
        assert_eq!(capsule(14., 42., 32.), (28., 0.));
    }

    #[test]
    fn selection_shine_outlasts_a_quick_click_and_stops_under_reduced_motion() {
        assert!(!selection_shining(None, 100., false));
        assert!(selection_shining(Some(100.), 100., false));
        assert!(selection_shining(Some(100.), 219.9, false));
        assert!(!selection_shining(Some(100.), 220., false));
        assert!(!selection_shining(Some(100.), 99., false));
        assert!(!selection_shining(Some(100.), 150., true));
    }
}
