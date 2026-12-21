//! The app's own controls: glass surfaces, bar sliders, section cards, buttons.

use crate::theme::*;
use eframe::egui::{self, Align2, Color32, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui, Vec2};

// ---------------------------------------------------------------- glass

/// What a glass surface shows behind it: a blurred copy of the photo.
#[derive(Clone, Copy)]
pub struct Glass {
    pub tex: Option<egui::TextureId>,
    /// The viewer area on screen.
    pub view: Rect,
    /// Where the whole photo currently sits on screen.
    pub img: Rect,
    /// Width / height of the blurred texture.
    pub aspect: f32,
}

impl Glass {
    pub fn plain() -> Self {
        Self { tex: None, view: Rect::NOTHING, img: Rect::NOTHING, aspect: 1.0 }
    }

    /// The blurred photo scaled to cover the whole viewer (the ambient backdrop).
    pub fn ambient_uv(&self, r: Rect) -> Rect {
        let av = (self.view.width() / self.view.height().max(1.0)).max(1e-3);
        let (uw, uh) = if av > self.aspect { (1.0, self.aspect / av) } else { (av / self.aspect, 1.0) };
        let (u0, v0) = ((1.0 - uw) * 0.5, (1.0 - uh) * 0.5);
        let fx = |x: f32| u0 + (x - self.view.left()) / self.view.width().max(1.0) * uw;
        let fy = |y: f32| v0 + (y - self.view.top()) / self.view.height().max(1.0) * uh;
        Rect::from_min_max(Pos2::new(fx(r.left()), fy(r.top())), Pos2::new(fx(r.right()), fy(r.bottom())))
    }

    fn uv(&self, r: Rect) -> Rect {
        if self.img.contains(r.center()) {
            // Over the photo: show what is actually underneath.
            let fx = |x: f32| (x - self.img.left()) / self.img.width().max(1.0);
            let fy = |y: f32| (y - self.img.top()) / self.img.height().max(1.0);
            Rect::from_min_max(Pos2::new(fx(r.left()), fy(r.top())), Pos2::new(fx(r.right()), fy(r.bottom())))
        } else {
            self.ambient_uv(r)
        }
    }

    pub fn shapes(&self, rect: Rect, radius: f32) -> Shape {
        let mut v = vec![Shape::from(egui::Shadow { offset: [0, 6], blur: 22, spread: 0, color: Color32::from_black_alpha(96) }.as_shape(rect, radius))];
        match self.tex {
            Some(tex) => {
                v.push(egui::epaint::RectShape::filled(rect, radius, Color32::from_gray(235)).with_texture(tex, self.uv(rect)).into());
                v.push(Shape::rect_filled(rect, radius, Color32::from_rgba_unmultiplied(44, 44, 52, 118)));
            }
            None => v.push(Shape::rect_filled(rect, radius, Color32::from_rgba_unmultiplied(52, 52, 58, 238))),
        }
        v.push(Shape::rect_stroke(rect, radius, Stroke::new(1.0, Color32::from_white_alpha(40)), StrokeKind::Inside));
        // A brighter top edge: light catching the material.
        let inset = radius.min(rect.height() * 0.5);
        v.push(Shape::line_segment([Pos2::new(rect.left() + inset, rect.top() + 0.5), Pos2::new(rect.right() - inset, rect.top() + 0.5)], Stroke::new(1.0, Color32::from_white_alpha(46))));
        Shape::Vec(v)
    }
}

/// Lays out `add` and paints a glass surface behind it.
pub fn glass_frame<R>(ui: &mut Ui, glass: &Glass, radius: f32, margin: egui::Margin, add: impl FnOnce(&mut Ui) -> R) -> egui::InnerResponse<R> {
    let idx = ui.painter().add(Shape::Noop);
    let r = egui::Frame::new().inner_margin(margin).show(ui, add);
    ui.painter().set(idx, glass.shapes(r.response.rect, radius));
    r
}

// ---------------------------------------------------------------- buttons

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    /// On a glass surface; `true` when it is the selected segment.
    Glass(bool),
    Primary,
    Secondary,
    /// No background until hovered.
    Quiet,
    Danger,
}

/// A text button with an optional leading icon.
pub fn button(ui: &mut Ui, icon: Option<char>, text: &str, kind: Kind) -> Response {
    let font = match kind {
        Kind::Primary => semibold(13.0),
        _ => medium(13.0),
    };
    let enabled = ui.is_enabled();
    let galley = (!text.is_empty()).then(|| ui.painter().layout_no_wrap(text.to_owned(), font, Color32::WHITE));
    let icon_w = if icon.is_some() { 16.0 } else { 0.0 };
    let gap = if icon.is_some() && galley.is_some() { 6.0 } else { 0.0 };
    let text_w = galley.as_ref().map(|g| g.size().x).unwrap_or(0.0);
    let pad = if galley.is_some() { 12.0 } else { 7.0 };
    let size = Vec2::new(pad * 2.0 + icon_w + gap + text_w, 28.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let hot = resp.hovered() && enabled;
        let down = resp.is_pointer_button_down_on() && enabled;
        let (fill, fg, radius) = match kind {
            Kind::Glass(sel) => {
                let a = if sel { 52 } else if down { 44 } else if hot { 28 } else { 0 };
                (Color32::from_white_alpha(a), TEXT, 14.0)
            }
            Kind::Primary => (if down { Color32::from_rgb(0, 106, 220) } else if hot { ACCENT_HOVER } else { ACCENT }, Color32::WHITE, 7.0),
            Kind::Secondary => (if down { Color32::from_rgb(88, 88, 94) } else if hot { CONTROL_HOVER } else { CONTROL }, TEXT, 7.0),
            Kind::Quiet => (if hot { CONTROL } else { Color32::TRANSPARENT }, TEXT2, 7.0),
            Kind::Danger => (if hot { CONTROL_HOVER } else { CONTROL }, BAD, 7.0),
        };
        let p = ui.painter();
        if fill != Color32::TRANSPARENT {
            p.rect_filled(rect, radius, fill);
        }
        let mut x = rect.left() + pad;
        if let Some(ic) = icon {
            p.text(Pos2::new(x + 8.0, rect.center().y), Align2::CENTER_CENTER, ic, icon_font(15.0), fg);
            x += icon_w + gap;
        }
        if let Some(g) = galley {
            p.galley(Pos2::new(x, rect.center().y - g.size().y * 0.5), g, fg);
        }
    }
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

/// The small capsule in a section header ("AUTO").
pub fn pill(ui: &mut Ui, text: &str) -> Response {
    let g = ui.painter().layout_no_wrap(text.to_owned(), semibold(10.5), Color32::WHITE);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(g.size().x + 16.0, 19.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let hot = resp.hovered();
        ui.painter().rect_filled(rect, 9.5, if hot { Color32::from_rgb(96, 96, 102) } else { Color32::from_rgb(70, 70, 75) });
        ui.painter().galley(rect.center() - g.size() * 0.5, g, if hot { Color32::WHITE } else { Color32::from_rgb(214, 214, 220) });
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The blue check that switches a whole section on and off.
pub fn check_toggle(ui: &mut Ui, on: &mut bool) -> Response {
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        if *on {
            p.circle_filled(rect.center(), 9.0, if resp.hovered() { ACCENT_HOVER } else { ACCENT });
            p.text(rect.center() + Vec2::new(0.0, 0.5), Align2::CENTER_CENTER, icon::CHECK, icon_font(12.0), Color32::WHITE);
        } else {
            p.circle_stroke(rect.center(), 8.5, Stroke::new(1.5, if resp.hovered() { TEXT2 } else { TEXT3 }));
        }
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A square icon-only button.
pub fn icon_button(ui: &mut Ui, ic: char, kind: Kind) -> Response {
    button(ui, Some(ic), "", kind)
}

// ---------------------------------------------------------------- text

pub fn text(ui: &mut Ui, s: &str, font: egui::FontId, color: Color32) -> Response {
    ui.label(egui::RichText::new(s).font(font).color(color))
}

/// Secondary explanatory text that wraps.
pub fn note(ui: &mut Ui, s: &str) -> Response {
    ui.label(egui::RichText::new(s).font(body(11.5)).color(TEXT3))
}

// ---------------------------------------------------------------- bar slider

pub struct Bar<'a> {
    pub label: &'a str,
    pub hint: &'a str,
    /// Value range in the setting's own units.
    pub min: f32,
    pub max: f32,
    /// Where the fill starts (0 for one-sided sliders and for the centre of two-sided ones).
    pub origin: f32,
    /// Double-click returns to this value.
    pub default: f32,
    /// Number of discrete positions (None = percent steps).
    pub steps: Option<u32>,
    /// Shown value = value × scale.
    pub scale: f32,
    /// Flip the direction (the stored setting grows to the left).
    pub invert: bool,
    pub value_text: Option<String>,
}

impl<'a> Bar<'a> {
    pub fn new(label: &'a str, hint: &'a str) -> Self {
        Self { label, hint, min: 0.0, max: 1.0, origin: 0.0, default: 0.0, steps: None, scale: 100.0, invert: false, value_text: None }
    }
    pub fn default(mut self, v: f32) -> Self {
        self.default = v;
        self
    }
    pub fn bipolar(mut self) -> Self {
        self.min = -1.0;
        self.max = 1.0;
        self.origin = 0.0;
        self
    }
    pub fn inverted(mut self) -> Self {
        self.invert = true;
        self
    }
    pub fn steps(mut self, n: u32) -> Self {
        self.steps = Some(n);
        self
    }
    pub fn value_text(mut self, s: String) -> Self {
        self.value_text = Some(s);
        self
    }
}

/// A Photos-style slider: the bar is the control, with its label and value inside.
/// Drag or click to set, hold Shift for fine steps, double-click for the recommended value.
pub fn bar(ui: &mut Ui, value: &mut f32, cfg: Bar) -> Response {
    let w = ui.available_width();
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::click_and_drag());
    let span = (cfg.max - cfg.min).max(1e-6);
    let sign = if cfg.invert { -1.0 } else { 1.0 };
    // `shown` runs left to right on screen; `value` is the stored setting.
    let to_shown = |v: f32| if cfg.invert { cfg.min + cfg.max - v } else { v };
    let snap = |v: f32| -> f32 {
        let v = v.clamp(cfg.min, cfg.max);
        match cfg.steps {
            Some(n) if n > 1 => cfg.min + ((v - cfg.min) / span * (n - 1) as f32).round() / (n - 1) as f32 * span,
            _ => (v * cfg.scale).round() / cfg.scale,
        }
    };
    let before = *value;
    if ui.is_enabled() {
        let id = resp.id;
        let pointer_x = resp.interact_pointer_pos().map(|p| p.x);
        let from_x = |x: f32| to_shown(cfg.min + ((x - rect.left()) / rect.width()).clamp(0.0, 1.0) * span);
        if resp.double_clicked() {
            *value = snap(cfg.default);
        } else if resp.drag_started() {
            if let Some(x) = pointer_x {
                ui.ctx().data_mut(|d| d.insert_temp(id, (*value, x)));
                if !ui.input(|i| i.modifiers.shift) {
                    *value = snap(from_x(x));
                }
            }
        } else if resp.dragged() {
            if let Some(x) = pointer_x {
                if ui.input(|i| i.modifiers.shift) {
                    // Fine adjustment: a quarter of the normal travel, relative to where the drag began.
                    let (v0, x0) = ui.ctx().data(|d| d.get_temp::<(f32, f32)>(id)).unwrap_or((*value, x));
                    *value = snap(v0 + sign * (x - x0) / rect.width() * span * 0.25);
                } else {
                    *value = snap(from_x(x));
                }
            }
        } else if resp.clicked() {
            if let Some(x) = pointer_x {
                *value = snap(from_x(x));
            }
        }
    }
    if *value != before {
        resp.mark_changed();
    }

    if ui.is_rect_visible(rect) {
        let p = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        let hot = resp.hovered() || resp.dragged();
        p.rect_filled(rect, 7.0, if hot { Color32::from_rgb(54, 54, 58) } else { TRACK });
        let x_of = |shown: f32| rect.left() + ((shown - cfg.min) / span).clamp(0.0, 1.0) * rect.width();
        let (xo, xv) = (x_of(cfg.origin), x_of(to_shown(*value)));
        let (a, b) = if xo <= xv { (xo, xv) } else { (xv, xo) };
        if b - a > 0.5 {
            let fill = Rect::from_min_max(Pos2::new(a, rect.top()), Pos2::new(b, rect.bottom()));
            let (l, r) = (if a <= rect.left() + 0.5 { 7 } else { 0 }, if b >= rect.right() - 0.5 { 7 } else { 0 });
            p.rect_filled(fill, egui::CornerRadius { nw: l, sw: l, ne: r, se: r }, if hot { Color32::from_rgb(88, 88, 94) } else { TRACK_FILL });
        }
        let mx = xv.clamp(rect.left() + 1.5, rect.right() - 1.5);
        p.rect_filled(Rect::from_min_max(Pos2::new(mx - 1.5, rect.top()), Pos2::new(mx + 1.5, rect.bottom())), 1.5, ACCENT);
        p.text(Pos2::new(rect.left() + 10.0, rect.center().y), Align2::LEFT_CENTER, cfg.label, medium(12.5), TEXT);
        let shown = match &cfg.value_text {
            Some(s) => s.clone(),
            None => {
                let n = (to_shown(*value) * cfg.scale).round() as i32;
                if cfg.min < 0.0 && n > 0 {
                    format!("+{n}")
                } else {
                    n.to_string()
                }
            }
        };
        p.text(Pos2::new(rect.right() - 10.0, rect.center().y), Align2::RIGHT_CENTER, shown, semibold(12.5), Color32::WHITE);
    }
    let resp = resp.on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    if cfg.hint.is_empty() {
        resp
    } else {
        resp.on_hover_text(cfg.hint)
    }
}

// ---------------------------------------------------------------- section card

#[derive(Default)]
pub struct CardOut {
    pub auto: bool,
    pub toggled: bool,
}

/// A collapsible section: chevron, icon and title on the left; "AUTO" and the on/off check on
/// the right. The body dims when the section is switched off.
#[allow(clippy::too_many_arguments)]
pub fn card(ui: &mut Ui, ic: char, title: &str, summary: Option<&str>, open: &mut bool, mut on: Option<&mut bool>, auto_hint: Option<&str>, body_ui: impl FnOnce(&mut Ui)) -> CardOut {
    let mut out = CardOut::default();
    let idx = ui.painter().add(Shape::Noop);
    let enabled = on.as_deref().copied().unwrap_or(true);
    let frame = egui::Frame::new().inner_margin(egui::Margin { left: 12, right: 12, top: 5, bottom: if *open { 12 } else { 5 } });
    let r = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        let (hrect, hresp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 30.0), Sense::click());
        let p = ui.painter();
        let cy = hrect.center().y;
        let dim = if enabled { 1.0 } else { 0.55 };
        p.text(Pos2::new(hrect.left() + 6.0, cy), Align2::CENTER_CENTER, if *open { icon::CHEVRON_DOWN } else { icon::CHEVRON_RIGHT }, icon_font(13.0), TEXT3);
        p.text(Pos2::new(hrect.left() + 27.0, cy), Align2::CENTER_CENTER, ic, icon_font(15.0), TEXT2.gamma_multiply(dim));
        let tg = p.layout_no_wrap(title.to_owned(), semibold(13.0), TEXT.gamma_multiply(dim));
        let title_right = hrect.left() + 42.0 + tg.size().x;
        p.galley(Pos2::new(hrect.left() + 42.0, cy - tg.size().y * 0.5), tg, TEXT);
        let mut right_edge = hrect.right();
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(hrect).layout(egui::Layout::right_to_left(egui::Align::Center)));
        child.spacing_mut().item_spacing.x = 8.0;
        if let Some(on) = on.as_deref_mut() {
            let t = check_toggle(&mut child, on).on_hover_text(if *on { "Switch this section off to compare. Its settings are kept." } else { "Switch this section back on." });
            out.toggled = t.changed();
            right_edge = t.rect.left();
        }
        if let Some(h) = auto_hint {
            // Collapsed sections stay quiet: summary and switch only.
            if enabled && *open {
                let a = pill(&mut child, "AUTO").on_hover_text(h);
                out.auto = a.clicked();
                right_edge = a.rect.left();
            }
        }
        if !*open {
            if let Some(s) = summary {
                let room = right_edge - title_right - 18.0;
                if room > 30.0 {
                    let g = ui.painter().layout_no_wrap(s.to_owned(), body(11.5), TEXT3);
                    if g.size().x <= room {
                        ui.painter().galley(Pos2::new(right_edge - 10.0 - g.size().x, cy - g.size().y * 0.5), g, TEXT3);
                    }
                }
            }
        }
        if hresp.clicked() {
            *open = !*open;
        }
        hresp.on_hover_cursor(egui::CursorIcon::PointingHand);
        if *open {
            ui.add_space(4.0);
            ui.add_enabled_ui(enabled, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                body_ui(ui);
            });
        }
    });
    ui.painter().set(idx, Shape::rect_filled(r.response.rect, 12.0, CARD));
    out
}

// ---------------------------------------------------------------- small pieces

/// A labelled level meter (analysis read-out).
pub fn meter(ui: &mut Ui, label: &str, v: f32, hint: &str) {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 20.0), Sense::hover());
    let p = ui.painter();
    let word = if v > 0.66 { "High" } else if v > 0.33 { "Medium" } else { "Low" };
    let col = if v > 0.66 { WARN } else if v > 0.33 { Color32::from_rgb(230, 200, 90) } else { GOOD };
    p.text(Pos2::new(rect.left(), rect.center().y), Align2::LEFT_CENTER, label, body(12.5), TEXT2);
    p.text(Pos2::new(rect.right(), rect.center().y), Align2::RIGHT_CENTER, word, medium(12.0), TEXT);
    let bar = Rect::from_min_max(Pos2::new(rect.left() + 122.0, rect.center().y - 2.5), Pos2::new(rect.right() - 62.0, rect.center().y + 2.5));
    p.rect_filled(bar, 2.5, TRACK);
    let mut fill = bar;
    fill.set_width((bar.width() * v.clamp(0.0, 1.0)).max(5.0));
    p.rect_filled(fill, 2.5, col);
    if !hint.is_empty() {
        resp.on_hover_text(hint);
    }
}

/// A thin determinate progress bar.
pub fn progress(ui: &mut Ui, frac: f32, width: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 4.0), Sense::hover());
    ui.painter().rect_filled(rect, 2.0, Color32::from_white_alpha(46));
    let mut f = rect;
    f.set_width((rect.width() * frac.clamp(0.0, 1.0)).max(4.0));
    ui.painter().rect_filled(f, 2.0, ACCENT);
}

/// A hairline separator with breathing room.
pub fn divider(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 9.0), Sense::hover());
    ui.painter().line_segment([Pos2::new(rect.left(), rect.center().y), Pos2::new(rect.right(), rect.center().y)], Stroke::new(1.0, HAIRLINE));
}

pub fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let t: String = s.chars().take(n.saturating_sub(1)).collect();
        format!("{t}…")
    }
}
