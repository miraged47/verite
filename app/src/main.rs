//! Verite — makes AI-generated photos look like real, unedited camera frames.

mod engine;
mod inspector;
mod sheets;
mod strip;
mod theme;
mod viewer;
mod widgets;

use eframe::egui::{self, Align2, Color32, Pos2, Rect, Vec2};
use engine::{BatchState, Cmd, ExportFormat, GenState, Msg, Preview};
use verite_core::analyze::Stats;
use verite_core::model::{self, GenProgress, SetupEvent, Status};
use verite_core::pipeline::{denoise_steps, ModelParams, Settings};
use verite_core::presets::{self, Look, Preset};
use verite_core::project::{self, PhotoEntry, ProjectFile};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};
use theme::*;
use viewer::{ViewMode, Viewer};
use widgets::{Glass, Kind};

const IMAGE_EXT: [&str; 8] = ["png", "jpg", "jpeg", "webp", "tif", "tiff", "bmp", "jfif"];
const MAC: bool = cfg!(target_os = "macos");

fn main() -> eframe::Result<()> {
    // The app used to be called Ham: carry its data folder over before anything reads it.
    model::migrate_data_dir();
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Verite")
        .with_inner_size([1440.0, 900.0])
        .with_min_inner_size([1080.0, 680.0])
        .with_drag_and_drop(true);
    if MAC {
        // The photo runs to the top edge of the window; the traffic lights float over it.
        viewport = viewport.with_fullsize_content_view(true).with_titlebar_shown(false).with_title_shown(false);
    }
    let opts = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native("Verite", opts, Box::new(|cc| Ok(Box::new(VeriteApp::new(cc)))))
}

// ---------------------------------------------------------------- preferences

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy)]
struct OpenCards {
    analysis: bool,
    look: bool,
    retexture: bool,
    finish: bool,
    pores: bool,
    tone: bool,
    camera: bool,
    fade: bool,
}

impl Default for OpenCards {
    /// Progressive disclosure: only what most photos need is open at first.
    fn default() -> Self {
        Self { analysis: false, look: true, retexture: true, finish: true, pores: false, tone: false, camera: false, fade: false }
    }
}

fn default_suffix() -> String {
    "_verite".into()
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
#[serde(default)]
struct Prefs {
    variant: String,
    auto_generate: bool,
    export: ExportFormat,
    /// The setup sheet is shown once, on first launch.
    #[serde(default)]
    setup_shown: bool,
    /// A saved preset used instead of "Auto" for photos added to a project.
    #[serde(default)]
    default_preset: Option<String>,
    #[serde(default)]
    open: OpenCards,
    /// Export destination; `None` = next to each original.
    #[serde(default)]
    export_dir: Option<PathBuf>,
    #[serde(default = "default_suffix")]
    suffix: String,
    #[serde(default)]
    recent: Vec<PathBuf>,
    /// Adapt a copied look to each photo's own analysis when applying it elsewhere.
    #[serde(default)]
    adapt: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            variant: "q8".into(),
            auto_generate: true,
            export: ExportFormat::Png8,
            setup_shown: false,
            default_preset: None,
            open: OpenCards::default(),
            export_dir: None,
            suffix: default_suffix(),
            recent: vec![],
            adapt: false,
        }
    }
}

impl Prefs {
    fn path() -> PathBuf {
        model::paths().data.join("preferences.json")
    }
    fn load() -> Prefs {
        std::fs::read_to_string(Self::path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }
    fn save(&self) {
        let p = Self::path();
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(p, s);
        }
    }
}

// ---------------------------------------------------------------- project state

#[derive(Clone, Copy, PartialEq)]
enum ExportMark {
    None,
    Working,
    Done,
    Failed,
}

struct Photo {
    path: PathBuf,
    name: String,
    /// How the photo will look before it has been opened (and analysed) in this session.
    look: Look,
    /// Its settings once known. `None` until the photo has been opened.
    settings: Option<Settings>,
    preset: Option<String>,
    thumb: Option<egui::TextureHandle>,
    thumb_failed: bool,
    mark: ExportMark,
    error: Option<String>,
}

impl Photo {
    fn new(path: PathBuf, look: Look, preset: Option<String>) -> Self {
        let name = path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        Self { path, name, look, settings: None, preset, thumb: None, thumb_failed: false, mark: ExportMark::None, error: None }
    }
    /// The look as it should be stored or handed to a batch job.
    fn stored_look(&self) -> Look {
        match &self.settings {
            Some(s) => Look::Fixed { settings: s.clone() },
            None => self.look.clone(),
        }
    }
}

#[derive(Default)]
struct Project {
    photos: Vec<Photo>,
    current: Option<usize>,
    selected: BTreeSet<usize>,
    file: Option<PathBuf>,
    /// Changed since it was last written to disk.
    dirty: Option<Instant>,
}

impl Project {
    fn title(&self) -> String {
        match &self.file {
            Some(f) => f.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "Project".into()),
            None => "Untitled Project".into(),
        }
    }
    fn touch(&mut self) {
        if self.dirty.is_none() {
            self.dirty = Some(Instant::now());
        }
    }
    fn to_file(&self) -> ProjectFile {
        let photos = self.photos.iter().map(|p| PhotoEntry { path: p.path.clone(), look: p.stored_look(), preset: p.preset.clone() }).collect();
        ProjectFile::new(photos, self.current.unwrap_or(0))
    }
}

/// The photo that is open in the editor.
struct DocView {
    path: PathBuf,
    w: usize,
    h: usize,
    stats: Stats,
    auto: Settings,
    src: egui::TextureHandle,
    overlay: egui::TextureHandle,
    result: Option<egui::TextureHandle>,
    backdrop: egui::TextureHandle,
}

#[derive(Default)]
struct SetupUi {
    open: bool,
    running: bool,
    stage: String,
    lines: Vec<String>,
    progress: f32,
    error: Option<String>,
    confirm_remove: bool,
}

/// What the model result on screen was made with: steps, seed, description.
type GenSig = (usize, u32, String);

fn gen_sig(m: &ModelParams) -> GenSig {
    (denoise_steps(m.regen), m.seed, m.scene.trim().to_string())
}

#[derive(Default)]
struct GenUi {
    running: bool,
    loading: bool,
    progress: Option<GenProgress>,
    started: Option<Instant>,
    error: Option<String>,
    last_seconds: Option<f32>,
    /// The result on screen includes model texture.
    textured: bool,
    made_with: Option<GenSig>,
    /// Waiting for the cache lookup that follows opening a photo.
    restoring: bool,
    /// The last run was held back because memory is short: (needed GB, free GB).
    low_memory: Option<(f32, f32)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Scope {
    Current,
    Selected,
    All,
}

struct ExportSheet {
    scope: Scope,
    use_model: bool,
}

struct JobUi {
    total: usize,
    pos: usize,
    name: String,
    stage: String,
    frac: f32,
    started: Instant,
    took: Option<f32>,
    result: Option<(usize, Vec<(String, String)>, bool, Option<PathBuf>)>,
}

#[derive(Default)]
struct PresetUi {
    /// Name being typed for a new preset.
    naming: Option<String>,
    naming_adaptive: bool,
    focus: bool,
    renaming: Option<(String, String)>,
    confirm_delete: Option<String>,
}

struct SyncSheet {
    all: bool,
}

struct Toast {
    text: String,
    at: Instant,
    reveal: Option<PathBuf>,
}

struct VeriteApp {
    engine: engine::Engine,
    prefs: Prefs,
    project: Project,
    doc: Option<DocView>,
    opening: Option<PathBuf>,
    settings: Settings,
    /// Last state recorded for undo.
    committed: Settings,
    undo: Vec<Settings>,
    redo: Vec<Settings>,
    sent: Option<Settings>,
    dirty_at: Option<Instant>,
    rendering: bool,
    viewer: Viewer,
    status: Status,
    setup: SetupUi,
    gen: GenUi,
    export: Option<ExportSheet>,
    job: Option<JobUi>,
    sync: Option<SyncSheet>,
    error: Option<String>,
    toast: Option<Toast>,
    want_generate: bool,
    presets: Vec<Preset>,
    pui: PresetUi,
    /// Copied look: settings and the "Auto" settings of the photo they came from.
    clipboard: Option<(Settings, Settings)>,
    thumb_tx: Sender<PathBuf>,
    thumb_rx: Receiver<(PathBuf, Option<(usize, usize, Vec<u8>)>)>,
    session: Option<ProjectFile>,
    title: String,
    cache_bytes: u64,
}

fn texture(ctx: &egui::Context, name: &str, p: Preview, smooth: bool) -> egui::TextureHandle {
    let img = egui::ColorImage::from_rgba_unmultiplied([p.w, p.h], &p.rgba);
    let opts = egui::TextureOptions {
        magnification: if smooth { egui::TextureFilter::Linear } else { egui::TextureFilter::Nearest },
        minification: egui::TextureFilter::Linear,
        wrap_mode: egui::TextureWrapMode::ClampToEdge,
        mipmap_mode: if smooth { None } else { Some(egui::TextureFilter::Linear) },
    };
    ctx.load_texture(name, img, opts)
}

fn is_image(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).map(|e| IMAGE_EXT.contains(&e.to_lowercase().as_str())).unwrap_or(false)
}

fn has_ext(p: &Path, ext: &str) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

/// Images among the given paths (including the first level of any folders).
fn collect_images(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = vec![];
    for p in paths {
        if p.is_dir() {
            if let Ok(rd) = std::fs::read_dir(p) {
                let mut inner: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|q| q.is_file() && is_image(q)).collect();
                inner.sort();
                out.extend(inner);
            }
        } else if is_image(p) {
            out.push(p.clone());
        }
    }
    out
}

fn reveal(p: &Path) {
    if MAC {
        let mut c = std::process::Command::new("open");
        if p.is_file() {
            c.arg("-R");
        }
        let _ = c.arg(p).spawn();
    } else {
        let dir = if p.is_file() { p.parent().unwrap_or(p) } else { p };
        let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
    }
}

fn seconds_text(s: f32) -> String {
    if s < 90.0 {
        format!("{s:.0} s")
    } else {
        format!("{:.0} min {:02.0} s", (s / 60.0).floor(), s % 60.0)
    }
}

impl VeriteApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::install(&cc.egui_ctx);
        let engine = engine::start(cc.egui_ctx.clone());
        let prefs = Prefs::load();
        let v = model::variant(&prefs.variant);
        let status = model::status(&v);
        // Thumbnails are decoded on their own thread so the strip fills in without stalling.
        let (thumb_tx, trx) = channel::<PathBuf>();
        let (ttx, thumb_rx) = channel();
        let ctx = cc.egui_ctx.clone();
        std::thread::Builder::new()
            .name("verite-thumbs".into())
            .spawn(move || {
                for p in trx {
                    let t = verite_core::img::Rgb::load_thumbnail(&p, 192).ok();
                    if ttx.send((p, t)).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            })
            .ok();
        let session = project::load(&project::session_path()).ok().map(|(p, _)| p).filter(|p| !p.photos.is_empty());
        let mut app = Self {
            engine,
            prefs,
            project: Project::default(),
            doc: None,
            opening: None,
            settings: Settings::default(),
            committed: Settings::default(),
            undo: vec![],
            redo: vec![],
            sent: None,
            dirty_at: None,
            rendering: false,
            viewer: Viewer::default(),
            status,
            setup: SetupUi::default(),
            gen: GenUi::default(),
            export: None,
            job: None,
            sync: None,
            error: None,
            toast: None,
            want_generate: false,
            presets: presets::list(),
            pui: PresetUi::default(),
            clipboard: None,
            thumb_tx,
            thumb_rx,
            session,
            title: String::new(),
            cache_bytes: verite_core::cache::size_bytes(),
        };
        app.prefs.recent.retain(|p| p.is_file());
        if !app.status.ready() && !app.prefs.setup_shown {
            app.setup.open = true;
            app.prefs.setup_shown = true;
            app.prefs.save();
        }
        // Files given on the command line (or dropped on the app icon) open straight away.
        let args: Vec<PathBuf> = std::env::args().skip(1).map(PathBuf::from).filter(|p| p.exists()).collect();
        if !args.is_empty() {
            app.accept_files(args);
        }
        app
    }

    fn cmd(&self, c: Cmd) {
        let _ = self.engine.tx.send(c);
    }

    fn variant(&self) -> model::Variant {
        model::variant(&self.prefs.variant)
    }

    fn say(&mut self, text: impl Into<String>) {
        self.toast = Some(Toast { text: text.into(), at: Instant::now(), reveal: None });
    }

    fn current_photo(&self) -> Option<&Photo> {
        self.project.current.and_then(|i| self.project.photos.get(i))
    }

    // ------------------------------------------------------------ files and project

    fn open_dialog(&mut self) {
        let dlg = rfd::FileDialog::new().add_filter("Photos, projects and presets", &[&IMAGE_EXT[..], &[project::EXT, project::OLD_EXT, presets::EXT, presets::OLD_EXT]].concat()).add_filter("Photos", &IMAGE_EXT).set_title("Add Photos");
        if let Some(files) = dlg.pick_files() {
            self.accept_files(files);
        }
    }

    fn accept_files(&mut self, paths: Vec<PathBuf>) {
        if let Some(p) = paths.iter().find(|p| project::is_project_file(p)) {
            self.open_project(p.clone());
            return;
        }
        let preset_files: Vec<PathBuf> = paths.iter().filter(|p| presets::is_preset_file(p)).cloned().collect();
        if !preset_files.is_empty() {
            self.import_presets(&preset_files);
            if paths.len() == preset_files.len() {
                return;
            }
        }
        let files = collect_images(&paths);
        if files.is_empty() {
            self.error = Some("None of these files is a photo Verite can open. Supported formats: PNG, JPEG, WebP, TIFF and BMP.".into());
            return;
        }
        self.add_photos(files);
    }

    /// The look a newly added photo starts with: the user's default preset, otherwise Auto.
    fn starting_look(&self) -> (Look, Option<String>) {
        match self.prefs.default_preset.as_deref().and_then(|n| self.presets.iter().find(|p| p.name == n)) {
            Some(p) => (p.look(), Some(p.name.clone())),
            None => (Look::Auto, None),
        }
    }

    fn add_photos(&mut self, files: Vec<PathBuf>) {
        let (look, preset) = self.starting_look();
        let mut first_new = None;
        let mut existing = None;
        for f in files {
            match self.project.photos.iter().position(|p| p.path == f) {
                Some(i) => existing = existing.or(Some(i)),
                None => {
                    let _ = self.thumb_tx.send(f.clone());
                    self.project.photos.push(Photo::new(f, look.clone(), preset.clone()));
                    first_new = first_new.or(Some(self.project.photos.len() - 1));
                }
            }
        }
        if first_new.is_some() {
            self.project.touch();
        }
        if let Some(i) = first_new.or(existing) {
            self.select(i);
        }
    }

    /// Makes photo `i` the one being edited.
    fn select(&mut self, i: usize) {
        if i >= self.project.photos.len() {
            return;
        }
        self.project.selected = BTreeSet::from([i]);
        if self.project.current == Some(i) && (self.doc.is_some() || self.opening.is_some()) {
            return;
        }
        self.stash();
        self.project.current = Some(i);
        self.project.touch();
        self.open_current();
    }

    fn open_current(&mut self) {
        let Some(p) = self.current_photo().map(|p| p.path.clone()) else { return };
        self.error = None;
        self.opening = Some(p.clone());
        self.gen = GenUi::default();
        self.want_generate = false;
        self.dirty_at = None;
        self.cmd(Cmd::CancelGenerate);
        self.cmd(Cmd::Open(p));
    }

    /// Writes the working settings back to the current photo.
    fn stash(&mut self) {
        if let (Some(i), Some(d)) = (self.project.current, &self.doc) {
            if let Some(p) = self.project.photos.get_mut(i) {
                if p.path == d.path {
                    p.settings = Some(self.settings.clone());
                }
            }
        }
    }

    fn remove_photos(&mut self, which: &BTreeSet<usize>) {
        if which.is_empty() {
            return;
        }
        self.stash();
        let cur_path = self.current_photo().map(|p| p.path.clone());
        let first = *which.iter().next().unwrap();
        let mut i = 0;
        self.project.photos.retain(|_| {
            i += 1;
            !which.contains(&(i - 1))
        });
        self.project.touch();
        self.project.selected.clear();
        let keep = cur_path.and_then(|c| self.project.photos.iter().position(|p| p.path == c));
        match keep {
            Some(k) => {
                self.project.current = Some(k);
                self.project.selected.insert(k);
            }
            None => {
                self.doc = None;
                self.opening = None;
                self.project.current = None;
                if !self.project.photos.is_empty() {
                    self.select(first.min(self.project.photos.len() - 1));
                }
            }
        }
    }

    fn new_project(&mut self) {
        self.save_now();
        self.project = Project::default();
        self.doc = None;
        self.opening = None;
        self.gen = GenUi::default();
        self.session = None;
        let _ = std::fs::remove_file(project::session_path());
    }

    fn load_project(&mut self, file: ProjectFile, path: Option<PathBuf>, missing: usize) {
        self.save_now();
        self.project = Project { file: path, ..Default::default() };
        self.doc = None;
        self.opening = None;
        for e in file.photos {
            let _ = self.thumb_tx.send(e.path.clone());
            self.project.photos.push(Photo::new(e.path, e.look, e.preset));
        }
        if missing > 0 {
            self.say(format!("{missing} photo{} could not be found and {} left out.", if missing == 1 { "" } else { "s" }, if missing == 1 { "was" } else { "were" }));
        }
        if !self.project.photos.is_empty() {
            self.select(file.current.min(self.project.photos.len() - 1));
        }
        self.project.dirty = None;
    }

    fn open_project(&mut self, path: PathBuf) {
        match project::load(&path) {
            Ok((file, missing)) => {
                self.prefs.recent.retain(|p| p != &path);
                self.prefs.recent.insert(0, path.clone());
                self.prefs.recent.truncate(6);
                self.prefs.save();
                self.load_project(file, Some(path), missing.len());
            }
            Err(e) => self.error = Some(format!("The project could not be opened: {e:#}")),
        }
    }

    fn open_project_dialog(&mut self) {
        if let Some(p) = rfd::FileDialog::new().add_filter("Verite Project", &[project::EXT, project::OLD_EXT]).set_title("Open Project").pick_file() {
            self.open_project(p);
        }
    }

    fn save_project_as(&mut self) {
        let mut dlg = rfd::FileDialog::new().add_filter("Verite Project", &[project::EXT]).set_title("Save Project").set_file_name(format!("{}.{}", self.project.title(), project::EXT));
        if let Some(d) = self.current_photo().and_then(|p| p.path.parent().map(|d| d.to_path_buf())) {
            dlg = dlg.set_directory(d);
        }
        if let Some(mut path) = dlg.save_file() {
            if !has_ext(&path, project::EXT) {
                path.set_extension(project::EXT);
            }
            self.project.file = Some(path.clone());
            self.project.touch();
            self.save_now();
            self.prefs.recent.retain(|p| p != &path);
            self.prefs.recent.insert(0, path);
            self.prefs.recent.truncate(6);
            self.prefs.save();
            let _ = std::fs::remove_file(project::session_path());
            self.say("Project saved. Changes are saved automatically from now on.");
        }
    }

    /// Projects save themselves: named ones to their file, untitled ones to the session file.
    fn save_now(&mut self) {
        if self.project.dirty.take().is_none() {
            return;
        }
        self.stash();
        let path = self.project.file.clone().unwrap_or_else(project::session_path);
        if self.project.photos.is_empty() && self.project.file.is_none() {
            let _ = std::fs::remove_file(path);
            return;
        }
        if let Err(e) = project::save(&self.project.to_file(), &path) {
            self.error = Some(format!("The project could not be saved: {e:#}"));
        }
    }

    // ------------------------------------------------------------ editing

    /// Call after any change to the working settings.
    fn changed(&mut self) {
        if self.dirty_at.is_none() {
            self.dirty_at = Some(Instant::now());
        }
        if let Some(p) = self.project.current.and_then(|i| self.project.photos.get_mut(i)) {
            p.mark = ExportMark::None;
        }
        self.project.touch();
    }

    fn set_settings(&mut self, mut s: Settings, preset: Option<String>) {
        s.model.scene = self.settings.model.scene.clone();
        self.settings = s;
        if let Some(p) = self.project.current.and_then(|i| self.project.photos.get_mut(i)) {
            p.preset = preset;
        }
        self.changed();
    }

    fn stale(&self) -> bool {
        self.gen.textured && self.gen.made_with.as_ref() != Some(&gen_sig(&self.settings.model))
    }

    fn wants_texture(&self) -> bool {
        let e = self.settings.effective();
        e.texture.skin > 0.0 || e.texture.hair > 0.0 || e.texture.rest > 0.0
    }

    fn start_generate(&mut self) {
        self.start_generate_with(false);
    }

    /// `force` runs the model even when Verite thinks memory is short (the person asked for it).
    fn start_generate_with(&mut self, force: bool) {
        if self.doc.is_none() || self.gen.running || self.job.is_some() {
            return;
        }
        if !self.status.ready() {
            self.setup.open = true;
            return;
        }
        self.gen.running = true;
        self.gen.loading = false;
        self.gen.progress = None;
        self.gen.error = None;
        self.gen.low_memory = None;
        self.gen.started = Some(Instant::now());
        self.cmd(Cmd::Generate(self.settings.effective(), self.variant(), force));
    }

    fn do_undo(&mut self) {
        if let Some(prev) = self.undo.pop() {
            self.redo.push(self.settings.clone());
            self.settings = prev.clone();
            self.committed = prev;
            self.changed();
        }
    }

    fn do_redo(&mut self) {
        if let Some(next) = self.redo.pop() {
            self.undo.push(self.settings.clone());
            self.settings = next.clone();
            self.committed = next;
            self.changed();
        }
    }

    fn copy_look(&mut self) {
        if let Some(d) = &self.doc {
            let mut s = self.settings.clone();
            s.model.scene.clear();
            self.clipboard = Some((s, d.auto.clone()));
            self.say("Look copied. Select other photos and paste it with ⇧⌘V.");
        }
    }

    /// The look to give another photo, built from `settings` made on a photo whose Auto was `base`.
    fn look_from(&self, settings: &Settings, base: &Settings) -> Look {
        let mut s = settings.clone();
        s.model.scene.clear();
        if self.prefs.adapt {
            Look::Adaptive { settings: s, base: base.clone() }
        } else {
            Look::Fixed { settings: s }
        }
    }

    /// Gives `look` to the photos in `targets`. The open photo is updated live.
    fn apply_look_to(&mut self, targets: &BTreeSet<usize>, look: &Look, preset: Option<String>) -> usize {
        let mut n = 0;
        for &i in targets {
            if Some(i) == self.project.current {
                if let Some(d) = &self.doc {
                    let s = match look {
                        Look::Auto => d.auto.clone(),
                        Look::Fixed { settings } => settings.clone(),
                        Look::Adaptive { settings, base } => presets::adapt(&d.auto, settings, base),
                    };
                    self.set_settings(s, preset.clone());
                    n += 1;
                }
                continue;
            }
            if let Some(p) = self.project.photos.get_mut(i) {
                p.settings = None;
                p.look = look.clone();
                p.preset = preset.clone();
                p.mark = ExportMark::None;
                n += 1;
            }
        }
        if n > 0 {
            self.project.touch();
        }
        n
    }

    fn paste_look(&mut self) {
        let Some((s, base)) = self.clipboard.clone() else {
            self.say("Nothing to paste yet. Copy a look first with ⇧⌘C.");
            return;
        };
        let look = self.look_from(&s, &base);
        let targets = self.project.selected.clone();
        let n = self.apply_look_to(&targets, &look, None);
        self.say(format!("Look pasted onto {n} photo{}.", if n == 1 { "" } else { "s" }));
    }

    // ------------------------------------------------------------ presets

    fn refresh_presets(&mut self) {
        self.presets = presets::list();
        if let Some(n) = &self.prefs.default_preset {
            if !self.presets.iter().any(|p| &p.name == n) {
                self.prefs.default_preset = None;
                self.prefs.save();
            }
        }
    }

    fn apply_preset(&mut self, p: &Preset) {
        let Some(d) = &self.doc else { return };
        let s = p.apply_to(&d.auto, "");
        self.set_settings(s, Some(p.name.clone()));
    }

    fn save_preset(&mut self, name: &str, adaptive: bool) {
        let Some(d) = &self.doc else { return };
        let p = Preset::new(name, &self.settings).with_base(&d.auto, adaptive);
        match presets::save(&p) {
            Ok(_) => {
                self.refresh_presets();
                if let Some(ph) = self.project.current.and_then(|i| self.project.photos.get_mut(i)) {
                    ph.preset = Some(p.name.clone());
                }
                self.project.touch();
                self.say(format!("Preset “{}” saved.", p.name));
            }
            Err(e) => self.error = Some(format!("The preset could not be saved: {e:#}")),
        }
    }

    fn import_presets(&mut self, files: &[PathBuf]) {
        let mut last: Option<Preset> = None;
        let mut errors = vec![];
        for f in files {
            match presets::import(f) {
                Ok(p) => last = Some(p),
                Err(e) => errors.push(format!("{e:#}")),
            }
        }
        self.refresh_presets();
        if let Some(p) = last {
            self.say(format!("Preset “{}” added.", p.name));
            if self.doc.is_some() {
                self.apply_preset(&p);
            }
        }
        if !errors.is_empty() {
            self.error = Some(format!("A preset could not be imported: {}", errors.join("; ")));
        }
    }

    // ------------------------------------------------------------ engine messages

    fn pump(&mut self, ctx: &egui::Context) {
        while let Ok((path, t)) = self.thumb_rx.try_recv() {
            for p in self.project.photos.iter_mut().filter(|p| p.path == path) {
                match &t {
                    Some((w, h, rgba)) => p.thumb = Some(texture(ctx, "thumb", Preview { w: *w, h: *h, rgba: rgba.clone() }, true)),
                    None => p.thumb_failed = true,
                }
            }
        }
        while let Ok(msg) = self.engine.rx.try_recv() {
            match msg {
                Msg::Opening => {}
                Msg::Opened { path, w, h, stats, auto, src, overlay, backdrop } => {
                    let Some(i) = self.project.current.filter(|&i| self.project.photos.get(i).is_some_and(|p| p.path == path)) else { continue };
                    self.opening = None;
                    let photo = &mut self.project.photos[i];
                    let settings = match &photo.settings {
                        Some(s) => s.clone(),
                        None => photo.look.resolve(&stats),
                    };
                    photo.settings = Some(settings.clone());
                    photo.error = None;
                    self.settings = settings.clone();
                    self.committed = settings;
                    self.undo.clear();
                    self.redo.clear();
                    self.doc = Some(DocView {
                        path,
                        w,
                        h,
                        stats: *stats,
                        auto: *auto,
                        src: texture(ctx, "source", src, false),
                        overlay: texture(ctx, "regions", overlay, true),
                        result: None,
                        backdrop: texture(ctx, "backdrop", backdrop, true),
                    });
                    self.viewer.reset();
                    self.gen = GenUi { restoring: true, ..Default::default() };
                    let eff = self.settings.effective();
                    self.sent = None;
                    self.rendering = true;
                    self.cmd(Cmd::Restore { settings: eff.clone(), variant: self.variant() });
                    self.cmd(Cmd::Render(eff));
                }
                Msg::OpenFailed(path, e) => {
                    if self.opening.as_ref() == Some(&path) {
                        self.opening = None;
                    }
                    if let Some(p) = self.project.photos.iter_mut().find(|p| p.path == path) {
                        p.error = Some(e.clone());
                    }
                    self.error = Some(format!("“{}” could not be opened: {e}", path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()));
                }
                Msg::Rendered { img, backdrop, textured, .. } => {
                    self.rendering = false;
                    self.gen.textured = textured;
                    if let Some(d) = self.doc.as_mut() {
                        d.result = Some(texture(ctx, "result", img, false));
                        d.backdrop = texture(ctx, "backdrop", backdrop, true);
                    }
                }
                Msg::Restored(found) => {
                    self.gen.restoring = false;
                    match found {
                        Some((params, seconds)) => {
                            self.gen.made_with = Some(gen_sig(&params));
                            self.gen.last_seconds = Some(seconds);
                            self.gen.textured = true;
                        }
                        None => self.want_generate = self.prefs.auto_generate && self.status.ready() && self.wants_texture(),
                    }
                }
                Msg::Gen(g) => match g {
                    GenState::Loading => self.gen.loading = true,
                    GenState::Progress(p) => {
                        self.gen.loading = false;
                        self.gen.progress = Some(p);
                    }
                    GenState::Done { seconds, params } => {
                        self.gen.running = false;
                        self.gen.last_seconds = Some(seconds);
                        self.gen.made_with = Some(gen_sig(&params));
                        self.gen.textured = true;
                        self.rendering = true;
                        self.cmd(Cmd::Render(self.settings.effective()));
                        self.cache_bytes = verite_core::cache::size_bytes();
                    }
                    GenState::Failed(e) => {
                        self.gen.running = false;
                        self.gen.error = Some(e);
                    }
                    GenState::Cancelled => self.gen.running = false,
                    GenState::LowMemory { need_gb, free_gb } => {
                        self.gen.running = false;
                        self.gen.low_memory = Some((need_gb, free_gb));
                        self.prefs.open.retexture = true;
                        self.toast = Some(Toast { text: "Retexture is on hold: not enough free memory. See Skin & Hair Retexture.".into(), at: Instant::now(), reveal: None });
                    }
                    GenState::OutOfMemory => {
                        self.gen.running = false;
                        self.gen.error = Some(engine::OUT_OF_MEMORY.into());
                        self.prefs.open.retexture = true;
                        self.error = Some(engine::OUT_OF_MEMORY.into());
                    }
                },
                Msg::Setup(ev) => match ev {
                    SetupEvent::Stage(s) => {
                        self.setup.stage = s;
                        self.setup.progress = 0.0;
                    }
                    SetupEvent::Line(l) => {
                        self.setup.lines.push(l);
                        if self.setup.lines.len() > 5 {
                            self.setup.lines.remove(0);
                        }
                    }
                    SetupEvent::Progress(p) => self.setup.progress = p,
                    SetupEvent::Done => {
                        self.setup.running = false;
                        self.setup.stage.clear();
                        self.say("The texture model is installed and ready.");
                        if self.doc.is_some() && !self.gen.textured && self.prefs.auto_generate {
                            self.want_generate = true;
                        }
                    }
                    SetupEvent::Failed(e) => {
                        self.setup.running = false;
                        self.setup.error = Some(e);
                    }
                },
                Msg::Status(s) => self.status = s,
                Msg::Exported(p) => {
                    if let Some(ph) = self.project.current.and_then(|i| self.project.photos.get_mut(i)) {
                        ph.mark = ExportMark::Done;
                    }
                    let name = p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                    self.toast = Some(Toast { text: format!("Exported {name}"), at: Instant::now(), reveal: Some(p) });
                }
                Msg::Error(e) => self.error = Some(e),
                Msg::CacheCleared => {
                    self.cache_bytes = 0;
                    self.say("Saved textures were cleared.");
                }
                Msg::Batch(b) => match b {
                    BatchState::Progress { pos, index, name, stage, frac } => {
                        if let Some(p) = self.project.photos.get_mut(index) {
                            p.mark = ExportMark::Working;
                        }
                        if let Some(j) = self.job.as_mut() {
                            j.pos = pos;
                            j.name = name;
                            j.stage = stage;
                            j.frac = frac;
                        }
                    }
                    BatchState::ItemDone { index, result } => {
                        if let Some(p) = self.project.photos.get_mut(index) {
                            match result {
                                Ok(_) => {
                                    p.mark = ExportMark::Done;
                                    p.error = None;
                                }
                                Err(e) => {
                                    p.mark = ExportMark::Failed;
                                    p.error = Some(e);
                                }
                            }
                        }
                    }
                    BatchState::Done { ok, failed, cancelled, folder } => {
                        for p in self.project.photos.iter_mut().filter(|p| p.mark == ExportMark::Working) {
                            p.mark = ExportMark::None;
                        }
                        self.cache_bytes = verite_core::cache::size_bytes();
                        if let Some(j) = self.job.as_mut() {
                            j.frac = 1.0;
                            j.took = Some(j.started.elapsed().as_secs_f32());
                            j.result = Some((ok, failed, cancelled, folder));
                        }
                        // The open photo may have gained a saved texture during the export.
                        if self.doc.is_some() && !self.gen.textured {
                            self.gen.restoring = true;
                            self.cmd(Cmd::Restore { settings: self.settings.effective(), variant: self.variant() });
                            self.cmd(Cmd::Render(self.settings.effective()));
                        }
                    }
                },
            }
        }
        if self.want_generate && self.doc.is_some() && !self.rendering && !self.gen.restoring {
            self.want_generate = false;
            if !self.gen.textured {
                self.start_generate();
            }
        }
        // Undo history: record a step once a change has settled (the pointer is up).
        if self.doc.is_some() && self.settings != self.committed && !ctx.input(|i| i.pointer.any_down()) && !ctx.egui_wants_keyboard_input() {
            self.undo.push(std::mem::replace(&mut self.committed, self.settings.clone()));
            if self.undo.len() > 100 {
                self.undo.remove(0);
            }
            self.redo.clear();
        }
        // Send changes to the engine after a short pause.
        if let Some(t) = self.dirty_at {
            let dragging = ctx.input(|i| i.pointer.any_down());
            let wait = if dragging { Duration::from_millis(120) } else { Duration::from_millis(30) };
            if t.elapsed() >= wait {
                // Model settings do not change a render; only a new run does.
                let mut eff = self.settings.effective();
                eff.model = ModelParams::default();
                if self.doc.is_some() && self.sent.as_ref() != Some(&eff) {
                    self.sent = Some(eff.clone());
                    self.rendering = true;
                    self.cmd(Cmd::Render(eff));
                }
                self.dirty_at = None;
            } else {
                ctx.request_repaint_after(wait);
            }
        }
        // Autosave.
        if let Some(t) = self.project.dirty {
            if t.elapsed() > Duration::from_millis(1200) && !ctx.input(|i| i.pointer.any_down()) {
                self.save_now();
            } else {
                ctx.request_repaint_after(Duration::from_millis(400));
            }
        }
    }

    // ------------------------------------------------------------ shortcuts

    fn shortcuts(&mut self, ctx: &egui::Context) -> bool {
        use egui::{Key, Modifiers};
        let cs = Modifiers::COMMAND | Modifiers::SHIFT;
        let hit = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_key(m, k));
        let modal = self.export.is_some() || self.job.is_some() || self.setup.open || self.sync.is_some() || self.error.is_some();
        if !modal {
            if hit(cs, Key::Z) {
                self.do_redo();
            } else if hit(Modifiers::COMMAND, Key::Z) {
                self.do_undo();
            }
            if hit(cs, Key::E) {
                self.export = Some(ExportSheet { scope: Scope::All, use_model: self.status.ready() });
            } else if hit(Modifiers::COMMAND, Key::E) && self.doc.is_some() {
                let scope = if self.project.selected.len() > 1 { Scope::Selected } else { Scope::Current };
                self.export = Some(ExportSheet { scope, use_model: self.status.ready() });
            }
            if hit(cs, Key::C) {
                self.copy_look();
            }
            if hit(cs, Key::V) {
                self.paste_look();
            }
            if hit(cs, Key::S) {
                self.save_project_as();
            } else if hit(Modifiers::COMMAND, Key::S) {
                if self.project.file.is_some() {
                    self.project.touch();
                    self.save_now();
                    self.say("Project saved.");
                } else if !self.project.photos.is_empty() {
                    self.save_project_as();
                }
            }
            if hit(Modifiers::COMMAND, Key::O) {
                self.open_dialog();
            }
            if hit(Modifiers::COMMAND, Key::N) {
                self.new_project();
            }
            if hit(Modifiers::COMMAND, Key::R) && self.doc.is_some() && !self.gen.running {
                if self.gen.textured && !self.stale() {
                    self.settings.model.seed = self.settings.model.seed.wrapping_add(101);
                    self.changed();
                }
                self.start_generate();
            }
            if hit(Modifiers::COMMAND, Key::A) && !ctx.egui_wants_keyboard_input() {
                self.project.selected = (0..self.project.photos.len()).collect();
            }
        }
        if self.gen.running && ctx.input(|i| i.key_pressed(Key::Escape)) && !modal {
            self.cmd(Cmd::CancelGenerate);
        }
        let mut peek = false;
        if !modal && !ctx.egui_wants_keyboard_input() && self.doc.is_some() {
            let (left, right, c, z, m) = ctx.input(|i| {
                (
                    i.key_pressed(Key::ArrowLeft) || i.key_pressed(Key::ArrowUp),
                    i.key_pressed(Key::ArrowRight) || i.key_pressed(Key::ArrowDown),
                    i.key_pressed(Key::C) && i.modifiers.is_none(),
                    i.key_pressed(Key::Z) && i.modifiers.is_none(),
                    (i.key_down(Key::M) || i.key_down(Key::Backslash)) && i.modifiers.is_none(),
                )
            });
            peek = m;
            if let Some(cur) = self.project.current {
                if left && cur > 0 {
                    self.select(cur - 1);
                }
                if right && cur + 1 < self.project.photos.len() {
                    self.select(cur + 1);
                }
            }
            if c {
                self.viewer.mode = if self.viewer.mode == ViewMode::Compare { ViewMode::After } else { ViewMode::Compare };
            }
            if z {
                if self.viewer.fit {
                    self.viewer.want_actual = true;
                } else {
                    self.viewer.fit = true;
                }
            }
        }
        peek
    }

    // ------------------------------------------------------------ viewer chrome

    fn project_menu(&mut self, ui: &mut egui::Ui) {
        ui.set_min_width(250.0);
        let has = !self.project.photos.is_empty();
        if ui.button("Add Photos…                                    ⌘O").clicked() {
            ui.close();
            self.open_dialog();
        }
        ui.separator();
        if ui.button("New Project                                      ⌘N").clicked() {
            ui.close();
            self.new_project();
        }
        if ui.button("Open Project…").clicked() {
            ui.close();
            self.open_project_dialog();
        }
        if !self.prefs.recent.is_empty() {
            ui.menu_button("Open Recent", |ui| {
                for p in self.prefs.recent.clone() {
                    let name = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                    if ui.button(name).on_hover_text(p.to_string_lossy()).clicked() {
                        ui.close();
                        self.open_project(p);
                    }
                }
            });
        }
        if ui.add_enabled(has, egui::Button::new("Save Project As…                         ⇧⌘S")).clicked() {
            ui.close();
            self.save_project_as();
        }
        ui.separator();
        if ui.add_enabled(has, egui::Button::new("Export All Photos…                       ⇧⌘E")).clicked() {
            ui.close();
            self.export = Some(ExportSheet { scope: Scope::All, use_model: self.status.ready() });
        }
        ui.separator();
        let label = if self.setup.running {
            "Texture Model: installing…"
        } else if self.status.ready() {
            "Texture Model: ready"
        } else {
            "Set Up the Texture Model…"
        };
        if ui.button(label).clicked() {
            ui.close();
            self.setup.open = true;
            self.cmd(Cmd::RefreshStatus(self.variant()));
        }
        if ui.button("Show Presets Folder").clicked() {
            ui.close();
            let d = presets::dir();
            let _ = std::fs::create_dir_all(&d);
            reveal(&d);
        }
        if self.project.file.is_some() {
            ui.separator();
            widgets::note(ui, "Changes to this project are saved automatically.");
        }
    }

    /// Floating glass controls over the photo.
    fn chrome(&mut self, ctx: &egui::Context, view: Rect, glass: &Glass, percent: f32) {
        let m = egui::Margin::symmetric(4, 4);
        let top = view.top() + 12.0;
        let left_inset = if MAC && self.project.photos.is_empty() { 84.0 } else { 14.0 };

        // Left: project.
        egui::Area::new(egui::Id::unique("bar-left")).order(egui::Order::Middle).fixed_pos(Pos2::new(view.left() + left_inset, top)).show(ctx, |ui| {
            widgets::glass_frame(ui, glass, 18.0, m, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let title = widgets::truncate(&self.project.title(), 26);
                    let r = widgets::button(ui, Some(icon::FOLDER), &title, Kind::Glass(false)).on_hover_text("Project, presets and the texture model");
                    egui::Popup::menu(&r).show(|ui| self.project_menu(ui));
                    if widgets::icon_button(ui, icon::PLUS, Kind::Glass(false)).on_hover_text("Add photos to this project (⌘O)").clicked() {
                        self.open_dialog();
                    }
                });
            });
        });

        // Centre: what the viewer shows.
        egui::Area::new(egui::Id::unique("bar-mid")).order(egui::Order::Middle).pivot(Align2::CENTER_TOP).fixed_pos(Pos2::new(view.center().x, top)).show(ctx, |ui| {
            widgets::glass_frame(ui, glass, 18.0, m, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for (mode, label, hint) in [
                        (ViewMode::Compare, "Compare", "Before and after, side by side. Drag the line. (C)"),
                        (ViewMode::After, "After", "Only the result. Hold M to see the original."),
                        (ViewMode::Before, "Before", "Only the original."),
                    ] {
                        if widgets::button(ui, None, label, Kind::Glass(self.viewer.mode == mode)).on_hover_text(hint).clicked() {
                            self.viewer.mode = mode;
                        }
                    }
                });
            });
        });

        // Right: zoom and export.
        egui::Area::new(egui::Id::unique("bar-right")).order(egui::Order::Middle).pivot(Align2::RIGHT_TOP).fixed_pos(Pos2::new(view.right() - 14.0, top)).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                widgets::glass_frame(ui, glass, 18.0, m, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        if widgets::button(ui, None, "Fit", Kind::Glass(self.viewer.fit)).on_hover_text("Show the whole photo (Z)").clicked() {
                            self.viewer.fit = true;
                        }
                        if widgets::button(ui, None, "100%", Kind::Glass(!self.viewer.fit && (percent - 100.0).abs() < 0.5)).on_hover_text("Actual pixels: the honest way to judge texture (Z)").clicked() {
                            self.viewer.want_actual = true;
                        }
                        if widgets::icon_button(ui, icon::SCAN_FACE, Kind::Glass(self.viewer.show_masks)).on_hover_text("Show the hair, skin and clothing regions Verite found").clicked() {
                            self.viewer.show_masks = !self.viewer.show_masks;
                            if self.viewer.show_masks && self.viewer.mode == ViewMode::After {
                                self.viewer.mode = ViewMode::Compare;
                            }
                        }
                    });
                });
                let idx = ui.painter().add(egui::Shape::Noop);
                let n = self.project.selected.len();
                let label = if n > 1 { format!("Export {n}…") } else { "Export…".to_string() };
                let r = widgets::button(ui, Some(icon::SHARE), &label, Kind::Primary).on_hover_text("Save the result as a new file. Originals are never changed. (⌘E)");
                ui.painter().set(idx, egui::Shadow { offset: [0, 6], blur: 20, spread: 0, color: Color32::from_black_alpha(90) }.as_shape(r.rect, 7.0));
                if r.clicked() {
                    let scope = if n > 1 { Scope::Selected } else { Scope::Current };
                    self.export = Some(ExportSheet { scope, use_model: self.status.ready() });
                }
            });
        });

        // Bottom left: what is on screen.
        if let Some(d) = &self.doc {
            let name = self.current_photo().map(|p| p.name.clone()).unwrap_or_default();
            egui::Area::new(egui::Id::unique("bar-info")).order(egui::Order::Middle).pivot(Align2::LEFT_BOTTOM).fixed_pos(Pos2::new(view.left() + 14.0, view.bottom() - 14.0)).interactable(false).show(ctx, |ui| {
                widgets::glass_frame(ui, glass, 14.0, egui::Margin::symmetric(12, 6), |ui| {
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                    widgets::text(ui, &format!("{}   {} × {}   {:.0}%", widgets::truncate(&name, 34), d.w, d.h, percent), medium(11.5), TEXT);
                });
            });
        }

        // Bottom centre: what the app is doing right now, with a way to stop it.
        let busy: Option<(String, Option<f32>, bool)> = if self.opening.is_some() && self.doc.is_some() {
            Some(("Analyzing the photo…".into(), None, false))
        } else if self.gen.running {
            let secs = self.gen.started.map(|t| t.elapsed().as_secs_f32()).unwrap_or(0.0);
            match (self.gen.loading, self.gen.progress) {
                (true, _) => Some(("Loading the texture model into memory…".into(), None, true)),
                (_, Some(p)) => {
                    let frac = (p.tile as f32 + p.step as f32 / p.steps.max(1) as f32) / p.tiles.max(1) as f32;
                    let eta = if frac > 0.08 { format!(" · about {} left", seconds_text((secs / frac - secs).max(1.0))) } else { String::new() };
                    let part = if p.tiles > 1 { format!(" · part {} of {}", p.tile + 1, p.tiles) } else { String::new() };
                    Some((format!("Retexturing skin and hair{part}{eta}"), Some(frac), true))
                }
                _ => Some(("Preparing…".into(), None, true)),
            }
        } else {
            None
        };
        let mut y = view.bottom() - 14.0;
        if let Some((text, frac, can_stop)) = busy {
            egui::Area::new(egui::Id::unique("bar-hud")).order(egui::Order::Middle).pivot(Align2::CENTER_BOTTOM).fixed_pos(Pos2::new(view.center().x, y)).show(ctx, |ui| {
                widgets::glass_frame(ui, glass, 20.0, egui::Margin { left: 14, right: 6, top: 6, bottom: 6 }, |ui| {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(14.0).color(Color32::WHITE));
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 4.0;
                            widgets::text(ui, &text, medium(12.5), TEXT);
                            if let Some(f) = frac {
                                widgets::progress(ui, f, 250.0);
                            }
                        });
                        if can_stop {
                            if widgets::button(ui, None, "Stop", Kind::Glass(false)).on_hover_text("Esc").clicked() {
                                self.cmd(Cmd::CancelGenerate);
                            }
                        } else {
                            ui.add_space(8.0);
                        }
                    });
                });
            });
            y -= 56.0;
        }
        let mut dismiss = false;
        if let Some(t) = &self.toast {
            let life = if t.reveal.is_some() { 7.0 } else { 4.5 };
            if t.at.elapsed().as_secs_f32() < life {
                egui::Area::new(egui::Id::unique("bar-toast")).order(egui::Order::Foreground).pivot(Align2::CENTER_BOTTOM).fixed_pos(Pos2::new(view.center().x, y)).show(ctx, |ui| {
                    widgets::glass_frame(ui, glass, 18.0, egui::Margin { left: 14, right: 6, top: 4, bottom: 4 }, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(icon::CIRCLE_CHECK.to_string()).font(icon_font(15.0)).color(GOOD));
                            widgets::text(ui, &t.text, medium(12.5), TEXT);
                            match &t.reveal {
                                Some(p) => {
                                    if widgets::button(ui, None, if MAC { "Show in Finder" } else { "Show File" }, Kind::Glass(false)).clicked() {
                                        reveal(p);
                                        dismiss = true;
                                    }
                                }
                                None => ui.add_space(8.0),
                            }
                        });
                    });
                });
                ctx.request_repaint_after(Duration::from_millis(250));
            } else {
                dismiss = true;
            }
        }
        if dismiss {
            self.toast = None;
        }
    }

    fn empty_state(&mut self, ui: &mut egui::Ui, hovering: bool) {
        let rect = ui.available_rect_before_wrap();
        ui.painter().rect_filled(rect, 0.0, VIEW_BG);
        let zone = Rect::from_center_size(rect.center(), Vec2::new(620.0f32.min(rect.width() - 80.0), 340.0f32.min(rect.height() - 80.0)));
        let col = if hovering { ACCENT } else { Color32::from_rgb(62, 62, 66) };
        ui.painter().rect_filled(zone, 22.0, if hovering { Color32::from_rgb(16, 28, 46) } else { Color32::from_rgb(20, 20, 22) });
        ui.painter().rect_stroke(zone, 22.0, egui::Stroke::new(if hovering { 2.0 } else { 1.0 }, col), egui::StrokeKind::Inside);
        ui.scope_builder(egui::UiBuilder::new().max_rect(zone.shrink(36.0)), |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(14.0);
                ui.label(egui::RichText::new(icon::IMAGES.to_string()).font(icon_font(40.0)).color(if hovering { ACCENT } else { TEXT3 }));
                ui.add_space(12.0);
                widgets::text(ui, if hovering { "Drop to add" } else { "Drop photos here" }, semibold(24.0), TEXT);
                ui.add_space(6.0);
                widgets::text(ui, "Verite rebuilds skin and hair texture so AI photos look like real camera frames.", body(13.5), TEXT2);
                widgets::text(ui, "Light, color and identity stay exactly as they are.", body(13.5), TEXT2);
                ui.add_space(18.0);
                ui.horizontal(|ui| {
                    let w = 132.0 + 8.0 + 128.0;
                    ui.add_space(((ui.available_width() - w) * 0.5).max(0.0));
                    if widgets::button(ui, None, "Choose Photos…", Kind::Primary).on_hover_text("⌘O").clicked() {
                        self.open_dialog();
                    }
                    if widgets::button(ui, None, "Open Project…", Kind::Secondary).clicked() {
                        self.open_project_dialog();
                    }
                });
                ui.add_space(14.0);
                if let Some(s) = self.session.clone() {
                    let n = s.photos.len();
                    if widgets::button(ui, None, &format!("Continue where you left off · {n} photo{}", if n == 1 { "" } else { "s" }), Kind::Quiet).clicked() {
                        self.session = None;
                        self.load_project(s, None, 0);
                    }
                }
                for p in self.prefs.recent.clone().into_iter().take(3) {
                    let name = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                    if widgets::button(ui, Some(icon::FOLDER), &name, Kind::Quiet).on_hover_text(p.to_string_lossy()).clicked() {
                        self.open_project(p);
                    }
                }
            });
        });
        ui.painter().text(Pos2::new(rect.center().x, zone.bottom() + 26.0), Align2::CENTER_CENTER, "Several photos become one project you can edit and export together. Your originals are never changed.", body(12.0), TEXT3);
    }
}

impl eframe::App for VeriteApp {
    fn on_exit(&mut self) {
        self.project.touch();
        self.save_now();
        self.prefs.save();
        self.engine.shutdown();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.engine.set_max_texture(ctx.input(|i| i.max_texture_side));
        self.pump(&ctx);

        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        if !dropped.is_empty() && self.job.is_none() {
            self.accept_files(dropped);
        }
        let peek = self.shortcuts(&ctx);

        let title = if self.project.photos.is_empty() { "Verite".to_string() } else { format!("{} — Verite", self.project.title()) };
        if title != self.title {
            self.title = title.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        }

        let has_photos = !self.project.photos.is_empty();
        if has_photos {
            egui::Panel::left("strip").exact_size(112.0).resizable(false).frame(egui::Frame::new().fill(STRIP)).show(ui, |ui| self.strip(ui));
            egui::Panel::right("inspector").exact_size(348.0).resizable(false).frame(egui::Frame::new().fill(PANEL)).show(ui, |ui| self.inspector(ui));
        }
        egui::CentralPanel::default().frame(egui::Frame::new().fill(VIEW_BG)).show(ui, |ui| {
            let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
            let view = ui.available_rect_before_wrap();
            let mut glass = Glass::plain();
            let mut percent = 100.0;
            match &self.doc {
                Some(d) => {
                    let after = d.result.as_ref().unwrap_or(&d.src);
                    let before = if self.viewer.show_masks { &d.overlay } else { &d.src };
                    let out = self.viewer.show(ui, before, after, [d.w as f32, d.h as f32], Some(&d.backdrop), peek);
                    glass = out.glass;
                    percent = out.percent;
                }
                None if has_photos => {
                    ui.painter().rect_filled(view, 0.0, VIEW_BG);
                    let msg = match (&self.opening, self.current_photo().and_then(|p| p.error.clone())) {
                        (Some(_), _) => "Analyzing the photo…".to_string(),
                        (None, Some(e)) => format!("This photo could not be opened.\n{}", widgets::truncate(&e, 160)),
                        _ => "Select a photo on the left.".to_string(),
                    };
                    ui.painter().text(view.center(), Align2::CENTER_CENTER, msg, body(14.0), TEXT2);
                    if self.opening.is_some() {
                        ui.put(Rect::from_center_size(view.center() - Vec2::new(0.0, 34.0), Vec2::splat(20.0)), egui::Spinner::new().color(TEXT2));
                    }
                }
                None => self.empty_state(ui, hovering),
            }
            if MAC {
                // The band under the toolbar behaves like a title bar: drag to move, double-click to zoom.
                let band = Rect::from_min_max(view.min, Pos2::new(view.right(), view.top() + 52.0));
                let r = ui.interact(band, egui::Id::unique("titlebar-drag"), egui::Sense::click_and_drag());
                if r.drag_started() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                if r.double_clicked() {
                    let max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
                }
            }
            if has_photos {
                self.chrome(&ctx, view, &glass, percent);
                if hovering {
                    let r = view.shrink(10.0);
                    ui.painter().rect_stroke(r, 14.0, egui::Stroke::new(2.0, ACCENT), egui::StrokeKind::Inside);
                    ui.painter().add(glass.shapes(Rect::from_center_size(view.center(), Vec2::new(300.0, 44.0)), 22.0));
                    ui.painter().text(view.center(), Align2::CENTER_CENTER, "Drop to add to this project", semibold(14.0), TEXT);
                }
            } else if let Some(t) = &self.toast {
                if t.at.elapsed().as_secs_f32() < 4.5 {
                    ui.painter().text(Pos2::new(view.center().x, view.bottom() - 30.0), Align2::CENTER_CENTER, &t.text, medium(12.5), TEXT2);
                    ctx.request_repaint_after(Duration::from_millis(300));
                }
            }
        });

        self.sheets(&ctx);

        if self.gen.running || self.setup.running || self.job.as_ref().is_some_and(|j| j.result.is_none()) || self.opening.is_some() {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }
}
