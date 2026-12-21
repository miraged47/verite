//! The inspector: the look of the current photo, section by section.

use crate::theme::*;
use crate::widgets::{self, Bar, Kind};
use crate::{reveal, seconds_text, VeriteApp, SyncSheet};
use eframe::egui::{self, Align2, Color32, Pos2, Sense, Vec2};
use verite_core::model;
use verite_core::pipeline::{denoise_steps, preset as builtin, Settings};
use verite_core::presets::{self, Preset};

/// Two looks are the same if they differ only in what belongs to the photo (description, seed).
fn same_look(a: &Settings, b: &Settings) -> bool {
    let mut x = a.clone();
    let mut y = b.clone();
    x.model.scene.clear();
    y.model.scene.clear();
    x.model.seed = 0;
    y.model.seed = 0;
    // Strength is compared by the step it lands on.
    let (sx, sy) = (denoise_steps(x.model.regen), denoise_steps(y.model.regen));
    x.model.regen = 0.0;
    y.model.regen = 0.0;
    x == y && sx == sy
}

enum PresetAct {
    Apply(Preset),
    ApplyAll(Preset),
    Update(String),
    Revert(Preset),
    SetDefault(Option<String>),
    SetAdaptive(Preset, bool),
    Rename(String),
    Export(Preset),
    AskDelete(String),
    Import,
}

impl VeriteApp {
    /// A slider bound to one setting. Double-click returns it to the value Auto recommends.
    fn sbar(&mut self, ui: &mut egui::Ui, cfg: Bar, get: fn(&mut Settings) -> &mut f32) {
        let d = self.doc.as_ref().map(|d| *get(&mut d.auto.clone())).unwrap_or(0.0);
        if widgets::bar(ui, get(&mut self.settings), cfg.default(d)).changed() {
            self.changed();
        }
    }

    pub(crate) fn inspector(&mut self, ui: &mut egui::Ui) {
        let full = ui.available_rect_before_wrap();
        ui.scope_builder(egui::UiBuilder::new().max_rect(full.shrink2(Vec2::new(12.0, 0.0))), |ui| {
            ui.add_space(14.0);
            let Some(doc) = &self.doc else {
                let name = self.current_photo().map(|p| p.name.clone()).unwrap_or_default();
                widgets::text(ui, &widgets::truncate(&name, 34), semibold(14.0), TEXT);
                ui.add_space(6.0);
                if self.opening.is_some() {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(13.0).color(TEXT2));
                        widgets::text(ui, "Finding faces, skin and hair…", body(12.5), TEXT2);
                    });
                } else {
                    widgets::note(ui, "Settings appear here once a photo is open.");
                }
                return;
            };
            let stats = doc.stats.clone();
            let auto = doc.auto.clone();
            let (w, h) = (doc.w, doc.h);
            let name = self.current_photo().map(|p| p.name.clone()).unwrap_or_default();

            // Header: what is being edited, and a way back.
            ui.horizontal(|ui| {
                widgets::text(ui, &widgets::truncate(&name, 28), semibold(14.0), TEXT);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    if ui.add_enabled_ui(!self.redo.is_empty(), |ui| widgets::icon_button(ui, icon::REDO, Kind::Quiet)).inner.on_hover_text("Redo (⇧⌘Z)").clicked() {
                        self.do_redo();
                    }
                    if ui.add_enabled_ui(!self.undo.is_empty(), |ui| widgets::icon_button(ui, icon::UNDO, Kind::Quiet)).inner.on_hover_text("Undo (⌘Z)").clicked() {
                        self.do_undo();
                    }
                });
            });
            let who = match stats.face_count {
                0 => "no faces found".to_string(),
                1 => "1 face".to_string(),
                n => format!("{n} faces"),
            };
            // While the next photo is being read, the panel still shows the last one: say so and
            // hold the controls, so nobody edits a photo that is about to be replaced.
            let loading = self.opening.is_some();
            if loading {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(11.0).color(TEXT2));
                    widgets::text(ui, "Finding faces, skin and hair…", body(11.5), TEXT2);
                });
            } else {
                widgets::text(ui, &format!("{w} × {h}  ·  {who}"), body(11.5), TEXT3);
            }
            ui.add_space(8.0);

            let mut open = self.prefs.open;
            let mut on = self.settings.on;
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.set_width(ui.available_width());
                if loading {
                    ui.disable();
                }

                // ---- Look
                let look_sum = self.current_photo().and_then(|p| p.preset.clone());
                widgets::card(ui, icon::WAND, "Look", look_sum.as_deref(), &mut open.look, None, None, |ui| self.look_card(ui, &stats, &auto));

                // ---- Skin & hair retexture
                let sum = if !self.status.ready() {
                    "Needs setup".to_string()
                } else if self.gen.textured {
                    "Applied".to_string()
                } else {
                    "Not run yet".to_string()
                };
                let c = widgets::card(
                    ui,
                    icon::SPARKLES,
                    "Skin & Hair Retexture",
                    Some(&sum),
                    &mut open.retexture,
                    Some(&mut on.retexture),
                    Some("Set this section to the values Verite recommends for this photo"),
                    |ui| self.retexture_card(ui),
                );
                if c.auto {
                    self.settings.texture = auto.texture;
                    self.settings.model.regen = auto.model.regen;
                    self.changed();
                }

                // ---- Skin finish
                let t = self.settings.tone;
                let sum = if t.shine > 0.0 || t.fullness > 0.0 || t.face_light > 0.0 { format!("Shine {:.0}", t.shine * 100.0) } else { "Off".into() };
                let c = widgets::card(ui, icon::SUN_DIM, "Skin Finish", Some(&sum), &mut open.finish, Some(&mut on.skin_finish), Some("Set this section to the values Verite recommends for this photo"), |ui| {
                    self.sbar(ui, Bar::new("Tame Shine", "Calms the plastic, oily highlights on the forehead, nose and cheekbones. Only bright skin is touched; the rest of the frame is left alone."), |s| &mut s.tone.shine);
                    self.sbar(ui, Bar::new("Skin Richness", "Deepens the midtones of skin and hair and adds a little color: the opposite of a washed-out look. Black and the brightest skin stay where they are."), |s| &mut s.tone.fullness);
                    self.sbar(ui, Bar::new("Balance Face Light", "Brings the lit and shadowed sides of the face closer together. Use sparingly: it lowers the face's own contrast."), |s| &mut s.tone.face_light);
                    widgets::note(ui, "Works on skin and hair only.");
                });
                if c.auto {
                    self.settings.tone.shine = auto.tone.shine;
                    self.settings.tone.fullness = auto.tone.fullness;
                    self.settings.tone.face_light = auto.tone.face_light;
                    self.changed();
                }

                // ---- Pores
                let small_face = stats.face_count > 0 && stats.face_px * 0.0034 < 1.6;
                let sum = if self.settings.skin.amount > 0.0 { format!("{:.0}", self.settings.skin.amount * 100.0) } else { "Off".into() };
                let c = widgets::card(ui, icon::FINGERPRINT, "Pores & Fine Texture", Some(&sum), &mut open.pores, Some(&mut on.pores), Some("Set this section to the values Verite recommends for this photo"), |ui| {
                    self.sbar(ui, Bar::new("Pore Detail", "Adds realistic pores and fine surface texture to skin. Instant, no model run. It changes brightness only: no spots, freckles, wrinkles or aging, and nothing on eyes, brows or lips."), |s| &mut s.skin.amount);
                    let size = self.settings.skin.scale;
                    let n = ((size - 0.5) * 200.0).round() as i32;
                    let label = if n == 0 { "Natural".to_string() } else { format!("{n:+}") };
                    let mut cfg = Bar::new("Pore Size", "Natural matches the size of the face in the frame. Left for finer pores, right for coarser ones.").value_text(label);
                    cfg.origin = 0.5;
                    self.sbar(ui, cfg, |s| &mut s.skin.scale);
                    if small_face && self.settings.skin.amount > 0.0 {
                        widgets::note(ui, "The face is too small in this photo for pores to be visible, so none are added.");
                    }
                });
                if c.auto {
                    self.settings.skin = auto.skin;
                    self.changed();
                }

                // ---- Tone recovery
                let r = self.settings.repair;
                let sum = if r.is_identity() { "Off".to_string() } else { format!("Tone {:.0} · Shadows {:.0}", r.compensate * 100.0, r.shadows * 100.0) };
                let c = widgets::card(ui, icon::CONTRAST, "Tone Recovery", Some(&sum), &mut open.tone, Some(&mut on.tone), Some("Set this section to the values Verite recommends for this photo"), |ui| {
                    self.sbar(ui, Bar::new("Restore Original Tone", "Brings back the overall tone that editing takes away: black point, brightness and overall contrast return to the original's. Local contrast is not boosted, so the HDR look does not come back."), |s| &mut s.repair.compensate);
                    self.sbar(ui, Bar::new("Restore Shadow Depth", "Retexturing can lift the small shadows that shape a face: eye sockets, under the nose, cheek hollows. This brings them back to their original depth, never darker. Highlights and halos are not restored."), |s| &mut s.repair.shadows);
                    self.sbar(ui, Bar::new("Midtone Brightness", "Right brightens the midtones, left makes them deeper and richer. Black and white stay fixed.").bipolar().inverted(), |s| &mut s.repair.gamma);
                    self.sbar(ui, Bar::new("Contrast", "Right adds contrast, left removes it. Black and white stay fixed, so nothing clips.").bipolar(), |s| &mut s.repair.contrast);
                });
                if c.auto {
                    self.settings.repair = auto.repair;
                    self.changed();
                }

                // ---- Camera
                let cam = self.settings.camera;
                let sum = format!("Soft {:.0} · Grain {:.0}", cam.softness * 100.0, cam.noise * 100.0);
                let c = widgets::card(ui, icon::APERTURE, "Camera Feel", Some(&sum), &mut open.camera, Some(&mut on.camera), Some("Set this section to the values Verite recommends for this photo"), |ui| {
                    self.sbar(ui, Bar::new("Lens Softness", "The gentle softness of a phone lens and sensor. Nothing is ever sharpened."), |s| &mut s.camera.softness);
                    self.sbar(ui, Bar::new("Sensor Grain", "Fine grain that follows brightness, with a trace of color noise, like a real sensor."), |s| &mut s.camera.noise);
                    self.sbar(ui, Bar::new("Color Fringing", "A very slight color split toward the edges of the frame, as small lenses produce."), |s| &mut s.camera.fringe);
                    self.sbar(ui, Bar::new("Vignette", "A gentle fall-off of light in the corners."), |s| &mut s.camera.vignette);
                });
                if c.auto {
                    let seed = self.settings.camera.seed;
                    self.settings.camera = auto.camera;
                    self.settings.camera.seed = seed;
                    self.changed();
                }

                // ---- Whole-image fade
                let sum = if self.settings.tone.has_global() { "On" } else { "Off" };
                widgets::card(ui, icon::BLEND, "Fade the Whole Image", Some(sum), &mut open.fade, Some(&mut on.fade), None, |ui| {
                    widgets::note(ui, "These soften the entire frame and can make it look washed out, so they start at zero. With Restore Original Tone on, overall tone is brought back and only the local softening remains.");
                    self.sbar(ui, Bar::new("Flatten Local Contrast", "Reduces the crunchy, HDR-like contrast inside each area of the photo."), |s| &mut s.tone.local_contrast);
                    self.sbar(ui, Bar::new("Lower Contrast", "Lowers the contrast of the whole frame."), |s| &mut s.tone.contrast);
                    self.sbar(ui, Bar::new("Tame Highlights", "Pulls the brightest areas down."), |s| &mut s.tone.highlights);
                    self.sbar(ui, Bar::new("Lift Shadows", "Raises the darkest areas; blacks turn gray."), |s| &mut s.tone.shadows);
                    self.sbar(ui, Bar::new("Desaturate", "Mutes all colors."), |s| &mut s.tone.saturation);
                });

                // ---- Analysis
                let sum = match stats.face_count {
                    0 => "No faces".to_string(),
                    _ => format!("Plastic skin: {}", if stats.plastic_score > 0.66 { "high" } else if stats.plastic_score > 0.33 { "medium" } else { "low" }),
                };
                widgets::card(ui, icon::INFO, "What Verite Found", Some(&sum), &mut open.analysis, None, None, |ui| {
                    if stats.face_count > 0 {
                        widgets::meter(ui, "Plastic skin", stats.plastic_score, "How much fine texture is missing from the skin.");
                        widgets::meter(ui, "Harsh face light", stats.harsh_light_score, "The gap between the lit and shadowed sides of the face, and how much shine there is.");
                    }
                    widgets::meter(ui, "HDR look", stats.hdr_score, "Estimated from local contrast, tonal range and saturation. For information only.");
                    let who = if stats.face_count == 0 {
                        "No faces were found, so settings apply to the whole frame.".to_string()
                    } else {
                        format!("Skin covers {:.0}% of the frame, hair {:.0}%. Auto settings are based on these readings.", stats.skin_area * 100.0, stats.hair_area * 100.0)
                    };
                    widgets::note(ui, &who);
                    if stats.depth_expanded {
                        widgets::note(ui, &format!("{}-bit source: its tonal steps were smoothed losslessly, and everything is processed in 32-bit, so tone changes cannot cause banding. Export as PNG 16-bit to keep that depth.", stats.source_bits));
                    }
                });
                ui.add_space(14.0);
            });
            if (open.analysis, open.look, open.retexture, open.finish, open.pores, open.tone, open.camera, open.fade)
                != (self.prefs.open.analysis, self.prefs.open.look, self.prefs.open.retexture, self.prefs.open.finish, self.prefs.open.pores, self.prefs.open.tone, self.prefs.open.camera, self.prefs.open.fade)
            {
                self.prefs.open = open;
                self.prefs.save();
            }
            if on != self.settings.on {
                self.settings.on = on;
                self.changed();
            }
        });
    }

    // ------------------------------------------------------------ Look

    fn look_card(&mut self, ui: &mut egui::Ui, stats: &verite_core::analyze::Stats, auto: &Settings) {
        // Starting points that adapt to the photo.
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            for (id, label, hint) in [
                ("auto", "Auto", "What Verite recommends for this photo, based on its analysis"),
                ("subtle", "Subtle", "A lighter touch: more of the original kept"),
                ("strong", "Strong", "A fuller rebuild of skin and hair, with more camera character"),
            ] {
                let s = if id == "auto" { auto.clone() } else { builtin(id, stats) };
                let is = same_look(&self.settings, &s);
                if widgets::button(ui, None, label, if is { Kind::Primary } else { Kind::Secondary }).on_hover_text(hint).clicked() && !is {
                    let mut s = s;
                    s.model.seed = self.settings.model.seed;
                    s.on = self.settings.on;
                    self.set_settings(s, None);
                }
            }
        });

        ui.add_space(4.0);
        let mut act: Option<PresetAct> = None;
        ui.horizontal(|ui| {
            widgets::text(ui, "MY PRESETS", semibold(10.5), TEXT3);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let r = widgets::icon_button(ui, icon::ELLIPSIS, Kind::Quiet);
                egui::Popup::menu(&r).show(|ui| {
                    ui.set_min_width(200.0);
                    if ui.button("Import Presets…").clicked() {
                        act = Some(PresetAct::Import);
                        ui.close();
                    }
                    if ui.button("Show Presets Folder").clicked() {
                        let d = presets::dir();
                        let _ = std::fs::create_dir_all(&d);
                        reveal(&d);
                        ui.close();
                    }
                    if self.prefs.default_preset.is_some() && ui.button("New Photos Start with Auto").clicked() {
                        act = Some(PresetAct::SetDefault(None));
                        ui.close();
                    }
                });
                if widgets::icon_button(ui, icon::PLUS, Kind::Quiet).on_hover_text("Save the current look as a preset").clicked() {
                    self.pui.renaming = None;
                    self.pui.confirm_delete = None;
                    self.pui.naming = Some(String::new());
                    self.pui.naming_adaptive = false;
                    self.pui.focus = true;
                }
            });
        });

        let active = self.current_photo().and_then(|p| p.preset.clone());
        let many = self.project.photos.len() > 1;
        if self.presets.is_empty() && self.pui.naming.is_none() {
            widgets::note(ui, "Dial in a look you like, then press + to keep it. A preset applies the same look to any photo in one click.");
        }
        for p in self.presets.clone() {
            let is_active = active.as_deref() == Some(p.name.as_str());
            let is_default = self.prefs.default_preset.as_deref() == Some(p.name.as_str());
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::click());
            let painter = ui.painter();
            if is_active {
                painter.rect_filled(rect, 7.0, Color32::from_rgba_unmultiplied(10, 132, 255, 70));
            } else if resp.hovered() {
                painter.rect_filled(rect, 7.0, CONTROL);
            }
            let mut tx = rect.left() + 10.0;
            if is_default {
                painter.text(Pos2::new(tx + 6.0, rect.center().y), Align2::CENTER_CENTER, icon::STAR, icon_font(12.0), WARN);
                tx += 18.0;
            }
            painter.text(Pos2::new(tx, rect.center().y), Align2::LEFT_CENTER, widgets::truncate(&p.name, 30), medium(12.5), TEXT);
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::right_to_left(egui::Align::Center)));
            let more = widgets::icon_button(&mut child, icon::ELLIPSIS, Kind::Quiet);
            // "Edited" sits inside the row: nothing below it moves when a slider is first touched.
            let edited = is_active && self.opening.is_none() && !same_look(&self.settings, &p.apply_to(auto, ""));
            if edited {
                widgets::text(&mut child, "Edited", medium(10.5), WARN).on_hover_text("The look has changed since this preset was applied. Use ⋯ to update the preset or go back to it.");
            } else if p.adaptive {
                widgets::text(&mut child, "Adaptive", body(10.5), TEXT2).on_hover_text("This preset adjusts itself to each photo's analysis.");
            }
            egui::Popup::menu(&more).show(|ui| {
                ui.set_min_width(230.0);
                if edited {
                    if ui.button("Update with Current Settings").on_hover_text(format!("Save the current look into “{}”.", p.name)).clicked() {
                        act = Some(PresetAct::Update(p.name.clone()));
                        ui.close();
                    }
                    if ui.button("Revert to Preset").on_hover_text("Go back to the preset's values.").clicked() {
                        act = Some(PresetAct::Revert(p.clone()));
                        ui.close();
                    }
                    ui.separator();
                }
                if many && ui.button("Apply to All Photos in Project").clicked() {
                    act = Some(PresetAct::ApplyAll(p.clone()));
                    ui.close();
                }
                let mut d = is_default;
                if ui.checkbox(&mut d, "Use for New Photos").on_hover_text("Photos you add start with this preset instead of Auto.").changed() {
                    act = Some(PresetAct::SetDefault(d.then(|| p.name.clone())));
                }
                let mut a = p.adaptive;
                let cb = ui.add_enabled(p.base.is_some(), egui::Checkbox::new(&mut a, "Adapt to Each Photo")).on_hover_text(
                    "Off: every photo gets exactly these values.\nOn: settings that depend on the photo (shine, pore detail, identity protection) follow each photo's own analysis, and only the changes you made are carried over.",
                );
                if cb.changed() {
                    act = Some(PresetAct::SetAdaptive(p.clone(), a));
                }
                ui.separator();
                if ui.button("Rename…").clicked() {
                    act = Some(PresetAct::Rename(p.name.clone()));
                    ui.close();
                }
                if ui.button("Export to File…").on_hover_text("Share this preset with someone else.").clicked() {
                    act = Some(PresetAct::Export(p.clone()));
                    ui.close();
                }
                if ui.button(egui::RichText::new("Delete…").color(BAD)).clicked() {
                    act = Some(PresetAct::AskDelete(p.name.clone()));
                    ui.close();
                }
            });
            if resp.on_hover_text("Apply this preset").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                act = Some(PresetAct::Apply(p.clone()));
            }
            if self.pui.confirm_delete.as_deref() == Some(p.name.as_str()) {
                ui.horizontal(|ui| {
                    widgets::text(ui, "Delete this preset?", body(12.0), TEXT2);
                    if widgets::button(ui, None, "Delete", Kind::Danger).clicked() {
                        match presets::delete(&p.name) {
                            Ok(()) => self.refresh_presets(),
                            Err(e) => self.error = Some(format!("{e:#}")),
                        }
                        self.pui.confirm_delete = None;
                    }
                    if widgets::button(ui, None, "Cancel", Kind::Quiet).clicked() {
                        self.pui.confirm_delete = None;
                    }
                });
            }
            if self.pui.renaming.as_ref().is_some_and(|(old, _)| old == &p.name) {
                let (old, mut new) = self.pui.renaming.take().unwrap();
                let mut keep = true;
                let mut commit = false;
                ui.horizontal(|ui| {
                    let r = ui.add(egui::TextEdit::singleline(&mut new).desired_width(170.0));
                    if std::mem::take(&mut self.pui.focus) {
                        r.request_focus();
                    }
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if widgets::button(ui, None, "Rename", Kind::Primary).clicked() || enter {
                        commit = true;
                    }
                    if widgets::button(ui, None, "Cancel", Kind::Quiet).clicked() {
                        keep = false;
                    }
                });
                if commit {
                    let n = new.trim().to_string();
                    match presets::rename(&old, &n) {
                        Ok(()) => {
                            if self.prefs.default_preset.as_deref() == Some(old.as_str()) {
                                self.prefs.default_preset = Some(n.clone());
                                self.prefs.save();
                            }
                            for ph in self.project.photos.iter_mut().filter(|ph| ph.preset.as_deref() == Some(old.as_str())) {
                                ph.preset = Some(n.clone());
                            }
                            self.refresh_presets();
                        }
                        Err(e) => {
                            self.error = Some(format!("{e:#}"));
                            self.pui.renaming = Some((old, new));
                        }
                    }
                } else if keep {
                    self.pui.renaming = Some((old, new));
                }
            }
        }

        // Naming a new preset.
        if let Some(mut name) = self.pui.naming.take() {
            let mut keep = true;
            let mut commit = false;
            let exists = !name.trim().is_empty() && self.presets.iter().any(|p| p.name == name.trim());
            ui.horizontal(|ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut name).hint_text("Name this look").desired_width(150.0));
                if std::mem::take(&mut self.pui.focus) {
                    r.request_focus();
                }
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let ok = !name.trim().is_empty();
                if ui.add_enabled_ui(ok, |ui| widgets::button(ui, None, if exists { "Replace" } else { "Save" }, Kind::Primary)).inner.clicked() || (enter && ok) {
                    commit = true;
                }
                if widgets::button(ui, None, "Cancel", Kind::Quiet).clicked() {
                    keep = false;
                }
            });
            ui.checkbox(&mut self.pui.naming_adaptive, "Adapt to each photo").on_hover_text(
                "Off: every photo gets exactly these values.\nOn: settings that depend on the photo (shine, pore detail, identity protection) follow each photo's own analysis, and only the changes you made are carried over.",
            );
            if commit {
                let n = name.trim().to_string();
                self.save_preset(&n, self.pui.naming_adaptive);
            } else if keep {
                self.pui.naming = Some(name);
            }
        }

        if let Some(n) = self.prefs.default_preset.clone() {
            widgets::note(ui, &format!("New photos start with “{n}”."));
        }

        if many {
            ui.add_space(2.0);
            widgets::divider(ui);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if widgets::button(ui, Some(icon::COPY), "Apply to Other Photos…", Kind::Secondary).on_hover_text("Give this photo's look to other photos in the project").clicked() {
                    self.sync = Some(SyncSheet { all: self.project.selected.len() <= 1 });
                }
            });
        }

        match act {
            Some(PresetAct::Apply(p)) | Some(PresetAct::Revert(p)) => self.apply_preset(&p),
            Some(PresetAct::ApplyAll(p)) => {
                let all = (0..self.project.photos.len()).collect();
                let n = self.apply_look_to(&all, &p.look(), Some(p.name.clone()));
                self.say(format!("“{}” applied to {n} photos.", p.name));
            }
            Some(PresetAct::Update(name)) => {
                let adaptive = self.presets.iter().find(|p| p.name == name).is_some_and(|p| p.adaptive);
                self.save_preset(&name, adaptive);
            }
            Some(PresetAct::SetDefault(d)) => {
                self.prefs.default_preset = d;
                self.prefs.save();
            }
            Some(PresetAct::SetAdaptive(mut p, a)) => {
                p.adaptive = a;
                match presets::save(&p) {
                    Ok(_) => self.refresh_presets(),
                    Err(e) => self.error = Some(format!("{e:#}")),
                }
            }
            Some(PresetAct::Rename(name)) => {
                self.pui.naming = None;
                self.pui.renaming = Some((name.clone(), name));
                self.pui.focus = true;
            }
            Some(PresetAct::Export(p)) => {
                if let Some(path) = rfd::FileDialog::new().add_filter("Verite Preset", &[presets::EXT]).set_file_name(format!("{}.{}", p.name, presets::EXT)).save_file() {
                    match presets::export(&p, &path) {
                        Ok(()) => self.say("Preset exported."),
                        Err(e) => self.error = Some(format!("The preset could not be exported: {e:#}")),
                    }
                }
            }
            Some(PresetAct::AskDelete(name)) => self.pui.confirm_delete = Some(name),
            Some(PresetAct::Import) => {
                if let Some(files) = rfd::FileDialog::new().add_filter("Verite Preset", &[presets::EXT, presets::OLD_EXT]).set_title("Import Presets").pick_files() {
                    self.import_presets(&files);
                }
            }
            None => {}
        }
    }

    // ------------------------------------------------------------ Retexture

    fn retexture_card(&mut self, ui: &mut egui::Ui) {
        if !self.status.ready() {
            widgets::note(ui, "Verite rebuilds skin and hair with an AI model that runs on this Mac, privately and offline. It needs a one-time download.");
            if self.setup.running {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(13.0).color(TEXT2));
                    widgets::text(ui, "Installing…", body(12.5), TEXT2);
                    if widgets::button(ui, None, "Show Progress", Kind::Secondary).clicked() {
                        self.setup.open = true;
                    }
                });
            } else if widgets::button(ui, None, "Set Up the Texture Model…", Kind::Primary).clicked() {
                self.setup.open = true;
            }
            return;
        }
        let stale = self.stale();
        let busy = self.job.is_some();
        if self.gen.running {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(13.0).color(TEXT2));
                widgets::text(ui, "Retexturing… progress is shown over the photo.", body(12.5), TEXT2);
            });
        } else {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (label, kind, hint) = if !self.gen.textured {
                    ("Retexture Skin & Hair", Kind::Primary, "Run the model on this photo (⌘R)")
                } else if stale {
                    ("Retexture with New Settings", Kind::Primary, "Strength or description changed since the last run (⌘R)")
                } else {
                    ("Try Another Variation", Kind::Secondary, "Run again for a slightly different texture (⌘R)")
                };
                if ui.add_enabled_ui(!busy, |ui| widgets::button(ui, None, label, kind)).inner.on_hover_text(hint).clicked() {
                    if self.gen.textured && !stale {
                        self.settings.model.seed = self.settings.model.seed.wrapping_add(101);
                        self.changed();
                    }
                    self.start_generate();
                }
                if let (Some(s), false) = (self.gen.last_seconds, stale) {
                    widgets::text(ui, &format!("took {}", seconds_text(s)), body(11.5), TEXT3);
                }
            });
            if stale {
                widgets::note(ui, "The photo still shows the previous run.");
            }
        }
        if let (Some((need, free)), false) = (self.gen.low_memory, self.gen.running) {
            let advice = if self.variant().id == model::VARIANTS[0].id { "Close a large app, or switch to the Smaller model under Texture Model, then try again." } else { "Close a large app and try again." };
            ui.label(egui::RichText::new(format!("{} {advice}", crate::engine::low_memory_text(need, free))).font(body(11.5)).color(WARN));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if widgets::button(ui, None, "Check Again", Kind::Secondary).on_hover_text("Look at free memory again and run if there is room").clicked() {
                    self.start_generate();
                }
                if widgets::button(ui, None, "Retexture Anyway", Kind::Quiet).on_hover_text("Run now. Verite watches memory while the model works and stops it if your Mac starts to run out.").clicked() {
                    self.start_generate_with(true);
                }
            });
        }
        if let Some(e) = self.gen.error.clone() {
            ui.label(egui::RichText::new(widgets::truncate(&e, 260)).font(body(11.5)).color(BAD));
            if widgets::button(ui, None, "Show Log Folder", Kind::Quiet).clicked() {
                let d = model::paths().logs;
                let _ = std::fs::create_dir_all(&d);
                reveal(&d);
            }
        }

        let steps = denoise_steps(self.settings.model.regen);
        self.sbar(
            ui,
            Bar::new("Retexture Strength", "How freely the model redraws texture. Low keeps close to the original and can leave some of the embossed AI look. High rebuilds texture fully, but the model starts inventing detail (Protect Identity holds that back). Changing this needs a new run.")
                .steps(7)
                .value_text(format!("{steps} of 7")),
            |s| &mut s.model.regen,
        );
        let textured = self.gen.textured;
        ui.add_enabled_ui(textured, |ui| {
            self.sbar(ui, Bar::new("New Skin Texture", "How much of the skin's texture comes from the model's rebuild. At 100, pores and micro-contrast are entirely new."), |s| &mut s.texture.skin);
            self.sbar(ui, Bar::new("New Hair Texture", "How much of the hair's texture comes from the model's rebuild."), |s| &mut s.texture.hair);
            self.sbar(ui, Bar::new("Clothing & Background", "Outside skin and hair, only the finest texture is taken from the model."), |s| &mut s.texture.rest);
            self.sbar(ui, Bar::new("Protect Identity", "Higher: only fine detail is taken from the model, and marks that belong to the person (scars, lashes, catchlights) are kept strictly. Lower: larger structures such as fine lines and strands may change too."), |s| &mut s.texture.identity_lock);
        });
        if !textured && !self.gen.running {
            widgets::note(ui, "These four sliders work once the photo has been retextured.");
        }
        ui.add_space(2.0);
        let r = ui.add(egui::TextEdit::singleline(&mut self.settings.model.scene).desired_width(f32::INFINITY).hint_text("Describe the photo (optional), e.g. a woman outdoors at dusk"));
        if r.changed() {
            self.changed();
        }
        r.on_hover_text("A short description in English helps the model. You can leave this empty.");
        if ui.checkbox(&mut self.prefs.auto_generate, "Retexture automatically when a photo opens").changed() {
            self.prefs.save();
        }
        widgets::note(ui, "Light, color and tonal range always come from your original.");
    }
}
