//! Before/after viewer: split line, zoom, pan, and the ambient backdrop the glass controls sit on.

use crate::theme::*;
use crate::widgets::Glass;
use eframe::egui::{self, Align2, Color32, Pos2, Rect, Sense, Stroke, Vec2};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ViewMode {
    Compare,
    After,
    Before,
}

pub struct Viewer {
    pub mode: ViewMode,
    pub fit: bool,
    pub want_actual: bool,
    pub show_masks: bool,
    /// Screen points per image pixel.
    zoom: f32,
    /// Image coordinate (pixels) at the centre of the view.
    center: Vec2,
    /// Position of the split line (0..1 of the view width).
    split: f32,
    drag_split: bool,
}

impl Default for Viewer {
    fn default() -> Self {
        Self { mode: ViewMode::Compare, fit: true, want_actual: false, show_masks: false, zoom: 1.0, center: Vec2::ZERO, split: 0.5, drag_split: false }
    }
}

pub struct ViewOut {
    pub glass: Glass,
    /// Zoom as a percentage of actual pixels.
    pub percent: f32,
}

/// Room kept free around a fitted photo so the floating controls never cover it.
const PAD_TOP: f32 = 64.0;
const PAD_SIDE: f32 = 22.0;
const PAD_BOTTOM: f32 = 54.0;

impl Viewer {
    pub fn reset(&mut self) {
        self.fit = true;
        self.show_masks = false;
    }

    /// `peek`: show the original for as long as the key is held.
    pub fn show(&mut self, ui: &mut egui::Ui, before: &egui::TextureHandle, after: &egui::TextureHandle, size: [f32; 2], backdrop: Option<&egui::TextureHandle>, peek: bool) -> ViewOut {
        let rect = ui.available_rect_before_wrap();
        let resp = ui.allocate_rect(rect, Sense::click_and_drag());
        let img = Vec2::new(size[0].max(1.0), size[1].max(1.0));
        let ppp = ui.ctx().pixels_per_point();
        let inner = Rect::from_min_max(Pos2::new(rect.left() + PAD_SIDE, rect.top() + PAD_TOP), Pos2::new(rect.right() - PAD_SIDE, rect.bottom() - PAD_BOTTOM));
        let fit_zoom = (inner.width() / img.x).min(inner.height() / img.y).max(0.01);
        if self.want_actual {
            self.want_actual = false;
            self.fit = false;
            self.zoom = 1.0 / ppp;
        }
        if resp.double_clicked() {
            if self.fit {
                // Zoom to actual pixels at the point that was double-clicked.
                if let Some(p) = resp.interact_pointer_pos() {
                    self.center = img * 0.5 + (p - inner.center()) / fit_zoom;
                }
                self.fit = false;
                self.zoom = 1.0 / ppp;
            } else {
                self.fit = true;
            }
        }
        if self.fit {
            self.zoom = fit_zoom;
            self.center = img * 0.5;
        }
        // A fitted photo is centred in the free area; once zoomed, the whole view is the stage.
        let anchor = if self.fit { inner.center() } else { rect.center() };

        // Pinch, mouse wheel or ⌘-scroll zooms; a two-finger scroll pans.
        if resp.hovered() {
            let (pinch, events, pointer, cmd) = ui.input(|i| (i.zoom_delta(), i.events.clone(), i.pointer.hover_pos(), i.modifiers.command));
            let mut factor = pinch;
            let mut pan = Vec2::ZERO;
            for ev in &events {
                if let egui::Event::MouseWheel { unit, delta, .. } = ev {
                    match unit {
                        egui::MouseWheelUnit::Point if !cmd => pan += *delta,
                        egui::MouseWheelUnit::Point => factor *= (delta.y * 0.004).exp(),
                        _ => factor *= (delta.y * 0.18).exp(),
                    }
                }
            }
            if (factor - 1.0).abs() > 1e-4 {
                let old = self.zoom;
                let new = (old * factor).clamp(fit_zoom * 0.5, 16.0 / ppp);
                if let Some(p) = pointer {
                    // Keep the point under the cursor where it is.
                    let under = self.center + (p - anchor) / old;
                    self.center = under - (p - rect.center()) / new;
                }
                self.zoom = new;
                self.fit = false;
            }
            if pan != Vec2::ZERO && !self.fit {
                self.center -= pan / self.zoom;
            }
        }
        let anchor = if self.fit { inner.center() } else { rect.center() };

        let mode = if peek { ViewMode::Before } else { self.mode };
        let split_x = rect.left() + self.split * rect.width();
        if resp.drag_started() {
            let near = resp.interact_pointer_pos().map(|p| (p.x - split_x).abs() < 16.0).unwrap_or(false);
            self.drag_split = mode == ViewMode::Compare && near;
        }
        if resp.dragged() {
            if self.drag_split {
                if let Some(p) = resp.interact_pointer_pos() {
                    self.split = ((p.x - rect.left()) / rect.width()).clamp(0.04, 0.96);
                }
            } else if !self.fit {
                self.center -= resp.drag_delta() / self.zoom;
            }
        }
        if resp.drag_stopped() {
            self.drag_split = false;
        }
        // Never let the photo leave the view entirely.
        self.center.x = self.center.x.clamp(0.0, img.x);
        self.center.y = self.center.y.clamp(0.0, img.y);

        let top_left = anchor - self.center * self.zoom;
        let img_rect = Rect::from_min_size(Pos2::new(top_left.x, top_left.y), img * self.zoom);
        let glass = Glass { tex: backdrop.map(|t| t.id()), view: rect, img: img_rect, aspect: backdrop.map(|t| t.aspect_ratio()).unwrap_or(1.0) };
        let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        let split_x = rect.left() + self.split * rect.width();
        let painter = ui.painter_at(rect);
        // Ambient backdrop: a dim, blurred echo of the photo. Dark enough to stay out of the
        // way when judging tone, present enough to give the glass something to show.
        painter.rect_filled(rect, 0.0, VIEW_BG);
        if let Some(b) = backdrop {
            painter.image(b.id(), rect, glass.ambient_uv(rect), Color32::from_gray(46));
        }
        painter.add(egui::Shadow { offset: [0, 10], blur: 36, spread: 0, color: Color32::from_black_alpha(130) }.as_shape(img_rect, 2.0));
        match mode {
            ViewMode::After => {
                painter.image(after.id(), img_rect, uv, Color32::WHITE);
            }
            ViewMode::Before => {
                painter.image(before.id(), img_rect, uv, Color32::WHITE);
            }
            ViewMode::Compare => {
                let left = Rect::from_min_max(rect.min, Pos2::new(split_x, rect.max.y));
                let right = Rect::from_min_max(Pos2::new(split_x, rect.min.y), rect.max);
                ui.painter_at(left).image(before.id(), img_rect, uv, Color32::WHITE);
                ui.painter_at(right).image(after.id(), img_rect, uv, Color32::WHITE);
                let (y0, y1) = (img_rect.top().max(rect.top()), img_rect.bottom().min(rect.bottom()));
                painter.line_segment([Pos2::new(split_x, y0), Pos2::new(split_x, y1)], Stroke::new(1.5, Color32::from_white_alpha(235)));
                let c = Pos2::new(split_x, (y0 + y1) * 0.5);
                painter.add(glass.shapes(Rect::from_center_size(c, Vec2::splat(30.0)), 15.0));
                painter.text(c + Vec2::new(-5.5, 0.0), Align2::CENTER_CENTER, "‹", semibold(15.0), Color32::WHITE);
                painter.text(c + Vec2::new(5.5, 0.0), Align2::CENTER_CENTER, "›", semibold(15.0), Color32::WHITE);
            }
        }
        // Labels flank the split line (or sit top-left in single views).
        let tag = |pos: Pos2, align: Align2, text: &str| {
            let g = painter.layout_no_wrap(text.to_string(), semibold(11.0), Color32::WHITE);
            let r = align.anchor_size(pos, g.size() + Vec2::new(18.0, 9.0));
            painter.add(glass.shapes(r, r.height() * 0.5));
            painter.galley(r.center() - g.size() * 0.5, g, Color32::WHITE);
        };
        let label_y = (img_rect.top() + 12.0).max(rect.top() + PAD_TOP + 2.0);
        let before_label = if self.show_masks { "Regions · hair red, face green, body skin yellow, clothing blue" } else if peek { "Original (hold)" } else { "Before" };
        match mode {
            ViewMode::Compare => {
                tag(Pos2::new(split_x - 10.0, label_y), Align2::RIGHT_TOP, before_label);
                tag(Pos2::new(split_x + 10.0, label_y), Align2::LEFT_TOP, "After");
            }
            ViewMode::After => {}
            ViewMode::Before => tag(Pos2::new(img_rect.left().max(rect.left()) + 12.0, label_y), Align2::LEFT_TOP, before_label),
        }
        if resp.hovered() && mode == ViewMode::Compare {
            if let Some(p) = ui.input(|i| i.pointer.hover_pos()) {
                if (p.x - split_x).abs() < 16.0 {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                }
            }
        }
        ViewOut { glass, percent: self.zoom * ppp * 100.0 }
    }
}
