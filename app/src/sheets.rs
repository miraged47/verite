//! Sheets: export, export progress, applying a look to other photos, model setup, errors.

use crate::engine::{output_path, BatchItem, BatchJob, Cmd, ExportFormat};
use crate::theme::*;
use crate::widgets::{self, Kind};
use crate::{reveal, seconds_text, ExportMark, VeriteApp, JobUi, Scope, MAC};
use eframe::egui::{self, Color32};
use verite_core::model;
use verite_core::presets::Look;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Instant;

/// A modal sheet with comfortable margins.
fn modal(ctx: &egui::Context, id: &'static str) -> egui::Modal {
    egui::Modal::new(egui::Id::unique(id)).frame(egui::Frame::window(&ctx.global_style()).inner_margin(egui::Margin::same(24))).backdrop_color(Color32::from_black_alpha(120))
}

fn title(ui: &mut egui::Ui, s: &str) {
    widgets::text(ui, s, semibold(17.0), TEXT);
    ui.add_space(4.0);
}

fn field_label(ui: &mut egui::Ui, s: &str) {
    ui.add_space(8.0);
    widgets::text(ui, s, semibold(11.0), TEXT3);
}

impl VeriteApp {
    fn targets(&self, scope: Scope) -> Vec<usize> {
        match scope {
            Scope::Current => self.project.current.into_iter().collect(),
            Scope::Selected => self.project.selected.iter().copied().collect(),
            Scope::All => (0..self.project.photos.len()).collect(),
        }
    }

    pub(crate) fn sheets(&mut self, ctx: &egui::Context) {
        self.export_sheet(ctx);
        self.job_sheet(ctx);
        self.sync_sheet(ctx);
        self.setup_sheet(ctx);
        if let Some(e) = self.error.clone() {
            let r = modal(ctx, "error").show(ctx, |ui| {
                ui.set_width(440.0);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(icon::ALERT.to_string()).font(icon_font(20.0)).color(WARN));
                    title(ui, if e == crate::engine::OUT_OF_MEMORY { "Retexture stopped to protect your Mac" } else { "Something went wrong" });
                });
                egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                    ui.label(egui::RichText::new(&e).font(body(13.0)).color(TEXT2));
                });
                ui.add_space(14.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| widgets::button(ui, None, "OK", Kind::Primary).clicked()).inner
            });
            if r.inner || r.should_close() {
                self.error = None;
            }
        }
    }

    // ------------------------------------------------------------ export

    fn export_sheet(&mut self, ctx: &egui::Context) {
        let Some(sheet) = self.export.as_mut() else { return };
        if self.project.photos.is_empty() {
            self.export = None;
            return;
        }
        let total = self.project.photos.len();
        let nsel = self.project.selected.len();
        let ready = self.status.ready();
        let mut scope = sheet.scope;
        if scope == Scope::Selected && nsel < 2 {
            scope = Scope::Current;
        }
        let mut use_model = sheet.use_model && ready;
        let mut start = false;
        let mut cancel = false;
        let mut pick_dir = false;
        let example = self.current_photo().map(|p| p.path.clone()).unwrap_or_else(|| PathBuf::from("photo.png"));
        let stem = example.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let prefs = &mut self.prefs;
        let mut prefs_changed = false;
        let count = match scope {
            Scope::Current => 1,
            Scope::Selected => nsel,
            Scope::All => total,
        };
        let r = modal(ctx, "export").show(ctx, |ui| {
            ui.set_width(460.0);
            title(ui, "Export");
            widgets::note(ui, "Results are saved as new files. Your originals are never changed, and existing files are never overwritten.");

            if total > 1 {
                field_label(ui, "WHICH PHOTOS");
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if widgets::button(ui, None, "This Photo", if scope == Scope::Current { Kind::Primary } else { Kind::Secondary }).clicked() {
                        scope = Scope::Current;
                    }
                    if nsel > 1 && widgets::button(ui, None, &format!("Selected ({nsel})"), if scope == Scope::Selected { Kind::Primary } else { Kind::Secondary }).clicked() {
                        scope = Scope::Selected;
                    }
                    if widgets::button(ui, None, &format!("All Photos ({total})"), if scope == Scope::All { Kind::Primary } else { Kind::Secondary }).clicked() {
                        scope = Scope::All;
                    }
                });
                if scope != Scope::Current {
                    widgets::note(ui, "Each photo is exported with its own settings.");
                }
            }

            field_label(ui, "FORMAT");
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for f in ExportFormat::ALL {
                    if widgets::button(ui, None, f.label(), if prefs.export == f { Kind::Primary } else { Kind::Secondary }).clicked() && prefs.export != f {
                        prefs.export = f;
                        prefs_changed = true;
                    }
                }
            });
            widgets::note(ui, prefs.export.hint());

            field_label(ui, "WHERE");
            let mut beside = prefs.export_dir.is_none();
            if ui.radio(beside, "Next to each original").clicked() && !beside {
                prefs.export_dir = None;
                prefs_changed = true;
                beside = true;
            }
            ui.horizontal(|ui| {
                let label = match &prefs.export_dir {
                    Some(d) => format!("In the folder “{}”", widgets::truncate(&d.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| d.to_string_lossy().to_string()), 30)),
                    None => "In one folder".to_string(),
                };
                if ui.radio(!beside, label).clicked() && beside {
                    pick_dir = true;
                }
                if widgets::button(ui, None, "Choose…", Kind::Secondary).clicked() {
                    pick_dir = true;
                }
            });

            field_label(ui, "FILE NAME");
            ui.horizontal(|ui| {
                widgets::text(ui, "Original name +", body(13.0), TEXT2);
                if ui.add(egui::TextEdit::singleline(&mut prefs.suffix).desired_width(90.0)).changed() {
                    prefs.suffix.retain(|c| !matches!(c, '/' | '\\' | ':'));
                    prefs_changed = true;
                }
            });
            widgets::note(ui, &format!("For example: {}{}.{}", widgets::truncate(&stem, 28), prefs.suffix, prefs.export.ext()));

            if scope != Scope::Current || !self.gen.textured {
                ui.add_space(10.0);
                ui.add_enabled(ready, egui::Checkbox::new(&mut use_model, "Retexture skin and hair where it has not been done yet"));
                if !ready {
                    widgets::note(ui, "The texture model is not installed, so photos are exported without retexturing.");
                } else if use_model && scope != Scope::Current {
                    widgets::note(ui, "Photos that were already retextured are exported right away. The others run through the model first, which is the slow part.");
                }
            }

            ui.add_space(16.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = if count == 1 { "Export".to_string() } else { format!("Export {count} Photos") };
                if widgets::button(ui, None, &label, Kind::Primary).clicked() {
                    start = true;
                }
                if widgets::button(ui, None, "Cancel", Kind::Secondary).clicked() {
                    cancel = true;
                }
            });
        });
        if let Some(s) = self.export.as_mut() {
            s.scope = scope;
            s.use_model = use_model;
        }
        if pick_dir {
            let mut dlg = rfd::FileDialog::new().set_title("Export Folder");
            if let Some(d) = self.prefs.export_dir.clone().or_else(|| example.parent().map(|p| p.to_path_buf())) {
                dlg = dlg.set_directory(d);
            }
            if let Some(d) = dlg.pick_folder() {
                self.prefs.export_dir = Some(d);
                prefs_changed = true;
            }
        }
        if prefs_changed {
            self.prefs.save();
        }
        if cancel || r.should_close() {
            self.export = None;
        }
        if start {
            self.export = None;
            self.start_export(scope, use_model);
        }
    }

    fn start_export(&mut self, scope: Scope, use_model: bool) {
        self.stash();
        let fmt = self.prefs.export;
        let dir = self.prefs.export_dir.clone();
        let suffix = if self.prefs.suffix.trim().is_empty() { "_verite".to_string() } else { self.prefs.suffix.clone() };
        let targets = self.targets(scope);
        // One open, finished photo: write exactly what is on screen.
        let on_screen_ok = self.gen.textured || !use_model || !self.wants_texture();
        if let ([i], Some(d), true, false) = (&targets[..], &self.doc, on_screen_ok, self.gen.running) {
            if Some(*i) == self.project.current {
                let path = output_path(&d.path, dir.as_deref(), &suffix, fmt, &[]);
                self.cmd(Cmd::Export { path, format: fmt, settings: self.settings.effective() });
                return;
            }
        }
        if self.gen.running {
            self.cmd(Cmd::CancelGenerate);
        }
        let mut taken: Vec<PathBuf> = vec![];
        let mut items = vec![];
        for i in targets {
            let Some(p) = self.project.photos.get_mut(i) else { continue };
            let look = p.stored_look();
            let scene = match &look {
                Look::Fixed { settings } => settings.model.scene.clone(),
                _ => String::new(),
            };
            let out = output_path(&p.path, dir.as_deref(), &suffix, fmt, &taken);
            taken.push(out.clone());
            p.mark = ExportMark::None;
            p.error = None;
            items.push(BatchItem { index: i, src: p.path.clone(), look, scene, seed: None, out });
        }
        if items.is_empty() {
            return;
        }
        self.job = Some(JobUi { total: items.len(), pos: 0, name: String::new(), stage: "Starting".into(), frac: 0.0, started: Instant::now(), took: None, result: None });
        self.cmd(Cmd::Batch(BatchJob { items, use_model, variant: self.variant(), format: fmt }));
    }

    fn job_sheet(&mut self, ctx: &egui::Context) {
        let Some(j) = self.job.as_ref() else { return };
        let mut stop = false;
        let mut close = false;
        let mut show: Option<PathBuf> = None;
        modal(ctx, if j.result.is_some() { "job-done" } else { "job" }).show(ctx, |ui| {
            ui.set_width(440.0);
            match &j.result {
                None => {
                    title(ui, &format!("Exporting {} of {}", (j.pos + 1).min(j.total), j.total));
                    widgets::text(ui, &format!("{}  ·  {}", widgets::truncate(&j.name, 34), j.stage), body(12.5), TEXT2);
                    ui.add_space(10.0);
                    widgets::progress(ui, j.frac, 440.0);
                    ui.add_space(6.0);
                    let secs = j.started.elapsed().as_secs_f32();
                    let eta = if j.frac > 0.06 && secs > 4.0 { format!("About {} left", seconds_text((secs / j.frac - secs).max(1.0))) } else { "Estimating time…".to_string() };
                    widgets::note(ui, &eta);
                    ui.add_space(12.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if widgets::button(ui, None, "Stop", Kind::Secondary).on_hover_text("Photos already exported are kept.").clicked() {
                            stop = true;
                        }
                    });
                }
                Some((ok, failed, cancelled, folder)) => {
                    let head = match (*ok, *cancelled) {
                        (0, true) => "Export stopped".to_string(),
                        (n, true) => format!("Stopped after {n} photo{}", if n == 1 { "" } else { "s" }),
                        (1, false) => "1 photo exported".to_string(),
                        (n, false) => format!("{n} photos exported"),
                    };
                    ui.horizontal(|ui| {
                        if *ok > 0 && failed.is_empty() && !*cancelled {
                            ui.label(egui::RichText::new(icon::CIRCLE_CHECK.to_string()).font(icon_font(20.0)).color(GOOD));
                        }
                        title(ui, &head);
                    });
                    if !failed.is_empty() {
                        widgets::text(ui, &format!("{} could not be exported:", if failed.len() == 1 { "1 photo".to_string() } else { format!("{} photos", failed.len()) }), medium(12.5), WARN);
                        egui::ScrollArea::vertical().max_height(120.0).show(ui, |ui| {
                            for (n, e) in failed {
                                widgets::note(ui, &format!("{n}: {}", widgets::truncate(e, 150)));
                            }
                        });
                    }
                    widgets::note(ui, &format!("Took {}.", seconds_text(j.took.unwrap_or(1.0).max(1.0))));
                    ui.add_space(14.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if widgets::button(ui, None, "Done", Kind::Primary).clicked() {
                            close = true;
                        }
                        if let (Some(f), true) = (folder, *ok > 0) {
                            if widgets::button(ui, None, if MAC { "Show in Finder" } else { "Show Folder" }, Kind::Secondary).clicked() {
                                show = Some(f.clone());
                            }
                        }
                    });
                }
            }
        });
        if stop {
            self.cmd(Cmd::CancelBatch);
            if let Some(j) = self.job.as_mut() {
                j.stage = "Stopping after this step…".into();
            }
        }
        if let Some(f) = show {
            reveal(&f);
        }
        if close {
            // Freeze the elapsed time shown; the sheet is going away.
            self.job = None;
        }
    }

    // ------------------------------------------------------------ apply look to others

    fn sync_sheet(&mut self, ctx: &egui::Context) {
        let Some(sheet) = self.sync.as_mut() else { return };
        let (Some(cur), Some(d)) = (self.project.current, self.doc.as_ref()) else {
            self.sync = None;
            return;
        };
        let others_sel: BTreeSet<usize> = self.project.selected.iter().copied().filter(|&i| i != cur).collect();
        let others_all: BTreeSet<usize> = (0..self.project.photos.len()).filter(|&i| i != cur).collect();
        if others_sel.is_empty() {
            sheet.all = true;
        }
        let mut all = sheet.all;
        let mut adapt = self.prefs.adapt;
        let mut apply = false;
        let mut cancel = false;
        let name = self.project.photos[cur].name.clone();
        let r = modal(ctx, "sync").show(ctx, |ui| {
            ui.set_width(440.0);
            title(ui, "Apply This Look to Other Photos");
            widgets::note(ui, &format!("The settings of “{}” replace the settings of the photos you choose.", widgets::truncate(&name, 40)));
            field_label(ui, "APPLY TO");
            if !others_sel.is_empty() {
                let n = others_sel.len();
                if ui.radio(!all, format!("The {} other selected photo{}", n, if n == 1 { "" } else { "s" })).clicked() {
                    all = false;
                }
            }
            let n = others_all.len();
            if ui.radio(all, format!("All {} other photo{} in the project", n, if n == 1 { "" } else { "s" })).clicked() {
                all = true;
            }
            if others_sel.is_empty() {
                widgets::note(ui, if MAC { "Tip: ⌘-click or ⇧-click photos in the strip to choose only some of them." } else { "Tip: Ctrl-click or Shift-click photos in the strip to choose only some of them." });
            }
            field_label(ui, "HOW");
            if ui.radio(!adapt, "Exactly the same values").clicked() {
                adapt = false;
            }
            if ui.radio(adapt, "Adapt to each photo").clicked() {
                adapt = true;
            }
            widgets::note(
                ui,
                if adapt {
                    "Settings that depend on the photo (shine, pore detail, identity protection) follow each photo's own analysis. Only the changes you made here are carried over."
                } else {
                    "Every photo gets identical slider values, whatever is in it."
                },
            );
            ui.add_space(16.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let n = if all { others_all.len() } else { others_sel.len() };
                if widgets::button(ui, None, &format!("Apply to {n} Photo{}", if n == 1 { "" } else { "s" }), Kind::Primary).clicked() {
                    apply = true;
                }
                if widgets::button(ui, None, "Cancel", Kind::Secondary).clicked() {
                    cancel = true;
                }
            });
        });
        if let Some(s) = self.sync.as_mut() {
            s.all = all;
        }
        if adapt != self.prefs.adapt {
            self.prefs.adapt = adapt;
            self.prefs.save();
        }
        if apply {
            let look = self.look_from(&self.settings, &d.auto);
            let preset = self.project.photos[cur].preset.clone();
            let targets = if all { others_all } else { others_sel };
            let n = self.apply_look_to(&targets, &look, preset);
            self.sync = None;
            self.say(format!("Look applied to {n} photo{}. Export them together with ⇧⌘E.", if n == 1 { "" } else { "s" }));
        } else if cancel || r.should_close() {
            self.sync = None;
        }
    }

    // ------------------------------------------------------------ model setup

    fn setup_sheet(&mut self, ctx: &egui::Context) {
        if !self.setup.open {
            return;
        }
        let mut close = false;
        let st = self.status;
        let r = modal(ctx, "setup").show(ctx, |ui| {
            ui.set_width(500.0);
            title(ui, "Texture Model");
            ui.label(egui::RichText::new("Verite rebuilds skin and hair with Z-Image Turbo, an AI model that runs on this Mac. Nothing is uploaded. Setup happens once and needs an internet connection; after that Verite works offline.").font(body(13.0)).color(TEXT2));
            ui.add_space(4.0);
            widgets::note(ui, "Everything is installed inside Verite's own folder. Your system and any Python you have are left untouched.");

            field_label(ui, "VERSION");
            ui.add_enabled_ui(!self.setup.running, |ui| {
                for v in model::VARIANTS.iter() {
                    let sel = self.prefs.variant == v.id;
                    let note = if v.id == "q8" { "recommended for Macs with 32 GB of memory or more" } else { "for Macs with less memory; slightly softer texture" };
                    if ui.radio(sel, format!("{}  —  {}", v.label, note)).clicked() && !sel {
                        self.prefs.variant = v.id.to_string();
                        self.prefs.save();
                        self.cmd(Cmd::RefreshStatus(model::variant(v.id)));
                    }
                }
            });

            ui.add_space(10.0);
            if self.setup.running {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(14.0).color(TEXT2));
                    widgets::text(ui, &self.setup.stage, medium(13.0), TEXT);
                });
                if self.setup.stage.contains("weights") {
                    ui.add_space(4.0);
                    widgets::progress(ui, self.setup.progress, 500.0);
                    widgets::note(ui, &format!("{:.0}% downloaded. You can keep working; this continues in the background.", self.setup.progress * 100.0));
                }
                for l in &self.setup.lines {
                    ui.label(egui::RichText::new(widgets::truncate(l, 84)).monospace().size(10.5).color(TEXT3));
                }
            } else {
                let (txt, col) = if st.ready() {
                    ("Installed and ready.", GOOD)
                } else if st.env_ready {
                    ("The runtime is installed; the model weights still need to be downloaded.", WARN)
                } else if st.model_ready {
                    ("The weights are downloaded; the runtime still needs to be installed.", WARN)
                } else {
                    ("Not installed yet.", TEXT2)
                };
                widgets::text(ui, txt, medium(13.0), col);
                if let Some(e) = &self.setup.error {
                    ui.add_space(4.0);
                    widgets::text(ui, "Setup did not finish:", medium(12.5), BAD);
                    egui::ScrollArea::vertical().max_height(110.0).show(ui, |ui| {
                        ui.label(egui::RichText::new(e).monospace().size(10.5).color(TEXT2));
                    });
                }
            }

            if st.ready() && self.cache_bytes > 0 {
                field_label(ui, "SAVED TEXTURES");
                ui.horizontal(|ui| {
                    widgets::text(ui, &format!("{:.1} GB on disk", self.cache_bytes as f64 / 1e9), body(13.0), TEXT2).on_hover_text("Verite keeps each retexture so a photo never has to be run twice. The oldest are removed automatically above 6 GB.");
                    if widgets::button(ui, None, "Clear", Kind::Secondary).on_hover_text("Photos will be retextured again the next time they need it.").clicked() {
                        self.cmd(Cmd::ClearCache);
                    }
                });
            }

            ui.add_space(16.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if widgets::button(ui, None, "Show Logs", Kind::Quiet).clicked() {
                    let d = model::paths().logs;
                    let _ = std::fs::create_dir_all(&d);
                    reveal(&d);
                }
                if !self.setup.running && (st.env_ready || st.model_ready) {
                    if self.setup.confirm_remove {
                        if widgets::button(ui, None, "Yes, Remove", Kind::Danger).clicked() {
                            self.setup.confirm_remove = false;
                            self.cmd(Cmd::Uninstall);
                        }
                        if widgets::button(ui, None, "Keep", Kind::Quiet).clicked() {
                            self.setup.confirm_remove = false;
                        }
                    } else if widgets::button(ui, None, "Remove Model…", Kind::Quiet).on_hover_text("Deletes the runtime and the downloaded weights to free disk space.").clicked() {
                        self.setup.confirm_remove = true;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.setup.running {
                        if widgets::button(ui, None, "Continue in Background", Kind::Primary).clicked() {
                            close = true;
                        }
                        if widgets::button(ui, None, "Stop Setup", Kind::Secondary).clicked() {
                            self.cmd(Cmd::CancelInstall);
                        }
                    } else if !st.ready() {
                        let v = self.variant();
                        let label = if st.env_ready || st.model_ready { "Finish Setup".to_string() } else { format!("Download and Install · {:.1} GB", v.bytes as f64 / 1e9 + 0.7) };
                        if widgets::button(ui, None, &label, Kind::Primary).clicked() {
                            self.setup.running = true;
                            self.setup.error = None;
                            self.setup.lines.clear();
                            self.setup.stage = "Starting…".into();
                            self.cmd(Cmd::Install(v));
                        }
                        if widgets::button(ui, None, "Not Now", Kind::Secondary).on_hover_text("You can still use the camera, tone and pore controls.").clicked() {
                            close = true;
                        }
                    } else if widgets::button(ui, None, "Done", Kind::Primary).clicked() {
                        close = true;
                    }
                });
            });
        });
        if close || r.should_close() {
            self.setup.open = false;
            self.setup.confirm_remove = false;
        }
    }
}
