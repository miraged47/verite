//! The project strip: every photo in the project, with selection and export state.

use crate::theme::*;
use crate::widgets;
use crate::{reveal, ExportMark, VeriteApp, MAC};
use eframe::egui::{self, Align2, Color32, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use verite_core::presets::Look;
use std::collections::BTreeSet;

enum Act {
    Select(usize),
    Toggle(usize),
    Range(usize),
    Copy,
    Paste,
    ResetAuto,
    Remove,
    Reveal(usize),
    Add,
}

const TILE: f32 = 84.0;

impl VeriteApp {
    pub(crate) fn strip(&mut self, ui: &mut egui::Ui) {
        let mut act: Option<Act> = None;
        let full = ui.available_rect_before_wrap();
        // On macOS the traffic lights sit over the top of this column.
        ui.add_space(if MAC { 40.0 } else { 12.0 });
        let count = self.project.photos.len();
        let nsel = self.project.selected.len();
        let footer = 30.0;
        egui::ScrollArea::vertical().auto_shrink([false, false]).max_height(ui.available_height() - footer).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            let mods = ui.input(|i| i.modifiers);
            for i in 0..count {
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), TILE), Sense::click());
                let tile = Rect::from_center_size(rect.center(), Vec2::splat(TILE));
                let photo = &self.project.photos[i];
                let current = self.project.current == Some(i);
                let selected = self.project.selected.contains(&i);
                if ui.is_rect_visible(rect) {
                    let p = ui.painter();
                    match &photo.thumb {
                        Some(t) => {
                            // Centre-crop to a square.
                            let a = t.aspect_ratio();
                            let uv = if a > 1.0 {
                                Rect::from_min_max(Pos2::new(0.5 - 0.5 / a, 0.0), Pos2::new(0.5 + 0.5 / a, 1.0))
                            } else {
                                Rect::from_min_max(Pos2::new(0.0, 0.5 - 0.5 * a), Pos2::new(1.0, 0.5 + 0.5 * a))
                            };
                            let tint = if selected || resp.hovered() { Color32::WHITE } else { Color32::from_gray(190) };
                            p.add(egui::epaint::RectShape::filled(tile, 9.0, tint).with_texture(t.id(), uv));
                        }
                        None => {
                            p.rect_filled(tile, 9.0, CARD);
                            if photo.thumb_failed {
                                p.text(tile.center(), Align2::CENTER_CENTER, icon::ALERT, icon_font(18.0), TEXT3);
                            }
                        }
                    }
                    if current {
                        p.rect_stroke(tile.expand(3.0), 12.0, Stroke::new(2.5, ACCENT), StrokeKind::Inside);
                    } else if selected {
                        p.rect_stroke(tile.expand(3.0), 12.0, Stroke::new(2.0, Color32::from_white_alpha(170)), StrokeKind::Inside);
                    }
                    let badge = Pos2::new(tile.right() - 13.0, tile.bottom() - 13.0);
                    match photo.mark {
                        ExportMark::Done => {
                            p.circle_filled(badge, 9.0, Color32::from_rgb(24, 24, 26));
                            p.text(badge, Align2::CENTER_CENTER, icon::CIRCLE_CHECK, icon_font(16.0), GOOD);
                        }
                        ExportMark::Failed => {
                            p.circle_filled(badge, 9.0, Color32::from_rgb(24, 24, 26));
                            p.text(badge, Align2::CENTER_CENTER, icon::ALERT, icon_font(16.0), WARN);
                        }
                        ExportMark::Working => {
                            p.circle_filled(badge, 9.0, Color32::from_rgb(24, 24, 26));
                            egui::Spinner::new().size(11.0).color(Color32::WHITE).paint_at(ui, Rect::from_center_size(badge, Vec2::splat(11.0)));
                        }
                        ExportMark::None => {}
                    }
                }
                let tip = match (&photo.error, photo.mark) {
                    (Some(e), _) => format!("{}\n{}", photo.name, widgets::truncate(e, 140)),
                    (None, ExportMark::Done) => format!("{}\nExported with its current settings", photo.name),
                    _ => photo.name.clone(),
                };
                let resp = resp.on_hover_text(tip);
                if resp.clicked() {
                    act = Some(if mods.command {
                        Act::Toggle(i)
                    } else if mods.shift {
                        Act::Range(i)
                    } else {
                        Act::Select(i)
                    });
                }
                let multi = nsel > 1 && selected;
                resp.context_menu(|ui| {
                    ui.set_min_width(210.0);
                    if !selected {
                        // A right-click on an unselected photo acts on that photo.
                        act = Some(Act::Select(i));
                    }
                    if ui.add_enabled(current && self.doc.is_some(), egui::Button::new("Copy Look                        ⇧⌘C")).clicked() {
                        act = Some(Act::Copy);
                        ui.close();
                    }
                    let paste = if multi { format!("Paste Look onto {nsel} Photos") } else { "Paste Look                       ⇧⌘V".to_string() };
                    if ui.add_enabled(self.clipboard.is_some(), egui::Button::new(paste)).clicked() {
                        act = Some(Act::Paste);
                        ui.close();
                    }
                    if ui.button(if multi { "Reset Selected to Auto" } else { "Reset to Auto" }).clicked() {
                        act = Some(Act::ResetAuto);
                        ui.close();
                    }
                    ui.separator();
                    if ui.button(if MAC { "Show in Finder" } else { "Show File" }).clicked() {
                        act = Some(Act::Reveal(i));
                        ui.close();
                    }
                    if ui.button(if multi { format!("Remove {nsel} Photos from Project") } else { "Remove from Project".to_string() }).on_hover_text("The original file stays where it is.").clicked() {
                        act = Some(Act::Remove);
                        ui.close();
                    }
                });
            }
            // Add more.
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), TILE * 0.6), Sense::click());
            let tile = Rect::from_center_size(rect.center(), Vec2::new(TILE, TILE * 0.6));
            let hot = resp.hovered();
            ui.painter().rect_stroke(tile, 9.0, Stroke::new(1.0, if hot { TEXT2 } else { HAIRLINE }), StrokeKind::Inside);
            ui.painter().text(tile.center(), Align2::CENTER_CENTER, icon::PLUS, icon_font(18.0), if hot { TEXT } else { TEXT3 });
            if resp.on_hover_text("Add photos (⌘O), or drop them anywhere").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                act = Some(Act::Add);
            }
            ui.add_space(8.0);
        });
        let foot = Rect::from_min_max(Pos2::new(full.left(), full.bottom() - footer), full.max);
        let label = if nsel > 1 { format!("{nsel} of {count} selected") } else if count == 1 { "1 photo".to_string() } else { format!("{count} photos") };
        ui.painter().text(foot.center(), Align2::CENTER_CENTER, label, body(11.0), TEXT3);

        match act {
            Some(Act::Select(i)) => self.select(i),
            Some(Act::Toggle(i)) => {
                if Some(i) != self.project.current {
                    if !self.project.selected.remove(&i) {
                        self.project.selected.insert(i);
                    }
                }
            }
            Some(Act::Range(i)) => {
                let a = self.project.current.unwrap_or(i);
                self.project.selected = (a.min(i)..=a.max(i)).collect();
            }
            Some(Act::Copy) => self.copy_look(),
            Some(Act::Paste) => self.paste_look(),
            Some(Act::ResetAuto) => {
                let targets: BTreeSet<usize> = self.project.selected.clone();
                let n = self.apply_look_to(&targets, &Look::Auto, None);
                self.say(format!("{n} photo{} reset to Auto.", if n == 1 { "" } else { "s" }));
            }
            Some(Act::Remove) => {
                let targets = self.project.selected.clone();
                self.remove_photos(&targets);
            }
            Some(Act::Reveal(i)) => {
                if let Some(p) = self.project.photos.get(i) {
                    reveal(&p.path);
                }
            }
            Some(Act::Add) => self.open_dialog(),
            None => {}
        }
    }
}
