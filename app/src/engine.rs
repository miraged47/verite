//! Background engine: analysis, rendering, the texture model, exports and setup all run here so
//! the interface never blocks.

use eframe::egui;
use verite_core::analyze::Stats;
use verite_core::cache;
use verite_core::filters::gauss_blur;
use verite_core::img::Rgb;
use verite_core::model::{self, GenProgress, SetupEvent, Status, Variant, Worker};
use verite_core::pipeline::{auto_settings, Document, Generated, ModelParams, Settings};
use verite_core::presets::Look;
use verite_core::seg::{Masks, Segmenter};
use verite_core::sysmem;
use verite_core::tone::ToneParams;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ExportFormat {
    Png8,
    Png16,
    Jpeg,
}

impl ExportFormat {
    pub const ALL: [ExportFormat; 3] = [ExportFormat::Jpeg, ExportFormat::Png8, ExportFormat::Png16];

    pub fn ext(&self) -> &'static str {
        match self {
            ExportFormat::Jpeg => "jpg",
            _ => "png",
        }
    }
    pub fn label(&self) -> &'static str {
        match self {
            ExportFormat::Png8 => "PNG",
            ExportFormat::Png16 => "PNG 16-bit",
            ExportFormat::Jpeg => "JPEG",
        }
    }
    pub fn hint(&self) -> &'static str {
        match self {
            ExportFormat::Png8 => "Lossless, 8 bits per channel. A safe default for sharing and compositing.",
            ExportFormat::Png16 => "Lossless, 16 bits per channel. Keeps the smoothed tonal steps for further grading. Large files.",
            ExportFormat::Jpeg => "Quality 95. Smallest files; best for delivery and social.",
        }
    }
}

pub fn save_image(img: &Rgb, path: &Path, fmt: ExportFormat) -> anyhow::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    match fmt {
        ExportFormat::Png8 => img.save_png8(path),
        ExportFormat::Png16 => img.save_png16(path),
        ExportFormat::Jpeg => img.save_jpeg(path, 95),
    }
}

/// One photo of a batch export.
#[derive(Clone, Debug)]
pub struct BatchItem {
    /// Index of the photo in the project (echoed back in progress messages).
    pub index: usize,
    pub src: PathBuf,
    pub look: Look,
    pub scene: String,
    pub seed: Option<u32>,
    pub out: PathBuf,
}

#[derive(Clone, Debug)]
pub struct BatchJob {
    pub items: Vec<BatchItem>,
    pub use_model: bool,
    pub variant: Variant,
    pub format: ExportFormat,
}

pub enum Cmd {
    Open(PathBuf),
    /// Settings are always sent in their effective form (switched-off sections neutralised).
    Render(Settings),
    /// Look for a cached texture for the open photo and attach it.
    Restore { settings: Settings, variant: Variant },
    /// Settings, model variant, and whether to run even when memory is short.
    Generate(Settings, Variant, bool),
    CancelGenerate,
    Export { path: PathBuf, format: ExportFormat, settings: Settings },
    Batch(BatchJob),
    CancelBatch,
    Install(Variant),
    CancelInstall,
    Uninstall,
    RefreshStatus(Variant),
    ClearCache,
    // internal
    GenFinished(u64, Result<Generated, String>, GenTag),
}

/// What a finished generation belongs to (for the texture cache).
pub struct GenTag {
    key: Option<String>,
    tone: ToneParams,
    source: PathBuf,
}

/// An 8-bit image for display.
pub struct Preview {
    pub w: usize,
    pub h: usize,
    pub rgba: Vec<u8>,
}

pub enum GenState {
    Loading,
    Progress(GenProgress),
    Done { seconds: f32, params: ModelParams },
    Failed(String),
    Cancelled,
    /// Not started: the Mac does not have enough free memory right now.
    LowMemory { need_gb: f32, free_gb: f32 },
    /// Stopped while running, to keep the Mac responsive.
    OutOfMemory,
}

/// What to tell someone when a run was stopped to protect the Mac.
pub const OUT_OF_MEMORY: &str = "Your Mac was running out of memory, so Verite shut the texture model down before the system could freeze. Your photos and settings are untouched. Close a large app (or choose the Smaller model under Texture Model) and try again.";

pub fn low_memory_text(need_gb: f32, free_gb: f32) -> String {
    format!("Not enough free memory for the texture model right now: it needs about {need_gb:.0} GB and {free_gb:.0} GB is free.")
}

pub enum BatchState {
    Progress { pos: usize, index: usize, name: String, stage: String, frac: f32 },
    ItemDone { index: usize, result: Result<PathBuf, String> },
    Done { ok: usize, failed: Vec<(String, String)>, cancelled: bool, folder: Option<PathBuf> },
}

pub enum Msg {
    Opening,
    Opened { path: PathBuf, w: usize, h: usize, stats: Box<Stats>, auto: Box<Settings>, src: Preview, overlay: Preview, backdrop: Preview },
    OpenFailed(PathBuf, String),
    Rendered { img: Preview, backdrop: Preview, textured: bool },
    /// Answer to `Cmd::Restore`: the cached texture's parameters, if one was found.
    Restored(Option<(ModelParams, f32)>),
    Gen(GenState),
    Setup(SetupEvent),
    Status(Status),
    Exported(PathBuf),
    Error(String),
    Batch(BatchState),
    CacheCleared,
}

fn preview(img: &Rgb, max_side: usize) -> Preview {
    let long = img.w.max(img.h);
    if long > max_side {
        let small = img.fit(max_side);
        Preview { w: small.w, h: small.h, rgba: small.to_rgba8() }
    } else {
        Preview { w: img.w, h: img.h, rgba: img.to_rgba8() }
    }
}

/// A small, heavily blurred copy of the image: what the glass controls show behind them.
fn backdrop(img: &Rgb) -> Preview {
    let small = img.fit(128);
    let ch: Vec<_> = (0..3).map(|c| gauss_blur(&small.channel(c), 3.5)).collect();
    let b = Rgb::from_planes(&ch[0], &ch[1], &ch[2]);
    Preview { w: b.w, h: b.h, rgba: b.to_rgba8() }
}

/// The regions the app found, tinted over the source (at analysis resolution).
fn overlay(src: &Rgb, m: &Masks) -> Preview {
    let mut o = src.resize(m.w, m.h);
    for i in 0..o.d.len() {
        let p = &mut o.d[i];
        let cols = [(m.hair.d[i], [0.86f32, 0.25, 0.25]), (m.face.d[i], [0.25, 0.78, 0.36]), (m.body.d[i], [0.95, 0.78, 0.25]), (m.cloth.d[i], [0.28, 0.44, 0.92])];
        for (a, c) in cols {
            for k in 0..3 {
                p[k] = p[k] * (1.0 - 0.5 * a) + c[k] * 0.5 * a;
            }
        }
    }
    Preview { w: o.w, h: o.h, rgba: o.to_rgba8() }
}

pub struct Engine {
    pub tx: Sender<Cmd>,
    pub rx: Receiver<Msg>,
    shared: Arc<Shared>,
}

impl Engine {
    /// Largest texture side the GPU accepts (previews are scaled down to fit).
    pub fn set_max_texture(&self, side: usize) {
        self.shared.max_texture.store(side.clamp(2048, 16384), Ordering::Relaxed);
    }

    /// Stops running jobs and the model worker when the app quits.
    pub fn shutdown(&self) {
        self.shared.gen_cancel.store(true, Ordering::Relaxed);
        self.shared.batch_cancel.store(true, Ordering::Relaxed);
        self.shared.install_cancel.store(true, Ordering::Relaxed);
        let t0 = Instant::now();
        while t0.elapsed() < std::time::Duration::from_millis(1500) {
            if let Ok(mut g) = self.shared.worker.try_lock() {
                if let Some(w) = g.take() {
                    w.stop();
                }
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

struct Shared {
    worker: Mutex<Option<Worker>>,
    gen_cancel: AtomicBool,
    install_cancel: Arc<AtomicBool>,
    batch_cancel: AtomicBool,
    busy_model: AtomicBool,
    max_texture: AtomicUsize,
    /// A running job was stopped by the memory watch (not by the user).
    mem_abort: AtomicBool,
    /// When the model last finished a job; an idle model is unloaded to give its memory back.
    model_used: Mutex<Instant>,
}

/// An unused model is dropped from memory after this long.
const IDLE_UNLOAD: std::time::Duration = std::time::Duration::from_secs(150);

/// Watches memory while the model loads or runs. If the Mac starts to run short it raises the
/// job's cancel flag, which makes the worker process exit and hand all of its memory back.
struct MemWatch {
    done: Arc<AtomicBool>,
}

impl MemWatch {
    fn start(shared: &Arc<Shared>, batch: bool) -> MemWatch {
        let done = Arc::new(AtomicBool::new(false));
        let (done2, shared2) = (done.clone(), shared.clone());
        let begin = sysmem::read();
        std::thread::Builder::new()
            .name("verite-memwatch".into())
            .spawn(move || {
                while !done2.load(Ordering::Relaxed) {
                    if sysmem::must_stop(begin, sysmem::read()) {
                        shared2.mem_abort.store(true, Ordering::SeqCst);
                        if batch { &shared2.batch_cancel } else { &shared2.gen_cancel }.store(true, Ordering::SeqCst);
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(400));
                }
            })
            .ok();
        MemWatch { done }
    }
}

impl Drop for MemWatch {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Relaxed);
    }
}

/// Whether the model may start now. `Low` carries the numbers to show.
fn memory_verdict(shared: &Shared, v: &Variant) -> sysmem::Verdict {
    let loaded = match shared.worker.try_lock() {
        Ok(mut g) => g.as_mut().map(|w| w.variant.id == v.id && w.alive()).unwrap_or(false),
        Err(_) => true,
    };
    sysmem::check(sysmem::read(), sysmem::model_need_gb(v.bytes as f32 / 1e9, loaded))
}

pub fn start(ctx: egui::Context) -> Engine {
    let (tx, crx) = channel::<Cmd>();
    let (mtx, rx) = channel::<Msg>();
    let self_tx = tx.clone();
    let shared = Arc::new(Shared {
        worker: Mutex::new(None),
        gen_cancel: AtomicBool::new(false),
        install_cancel: Arc::new(AtomicBool::new(false)),
        batch_cancel: AtomicBool::new(false),
        busy_model: AtomicBool::new(false),
        max_texture: AtomicUsize::new(8192),
        mem_abort: AtomicBool::new(false),
        model_used: Mutex::new(Instant::now()),
    });
    let shared2 = shared.clone();
    std::thread::Builder::new()
        .name("verite-engine".into())
        .spawn(move || run(crx, self_tx, mtx, ctx, shared2))
        .expect("could not start the engine thread");
    Engine { tx, rx, shared }
}

fn run(crx: Receiver<Cmd>, self_tx: Sender<Cmd>, mtx: Sender<Msg>, ctx: egui::Context, shared: Arc<Shared>) {
    let send = {
        let mtx = mtx.clone();
        let ctx = ctx.clone();
        move |m: Msg| {
            let _ = mtx.send(m);
            ctx.request_repaint();
        }
    };
    let seg: Option<Arc<Segmenter>> = match Segmenter::new() {
        Ok(s) => Some(Arc::new(s)),
        Err(e) => {
            send(Msg::Error(format!("The analysis model could not be loaded: {e:#}")));
            None
        }
    };
    let mut doc: Option<Document> = None;
    let mut doc_id: u64 = 0;
    let mut pending: Option<Cmd> = None;
    let max_tex = |s: &Shared| s.max_texture.load(Ordering::Relaxed);

    loop {
        let cmd = match pending.take() {
            Some(c) => c,
            None => match crx.recv_timeout(std::time::Duration::from_secs(3)) {
                Ok(c) => c,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    unload_idle_model(&shared);
                    continue;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            },
        };
        match cmd {
            Cmd::Open(mut path) => {
                // Only the most recent request matters when the user flips through photos.
                loop {
                    match crx.try_recv() {
                        Ok(Cmd::Open(p)) => path = p,
                        Ok(Cmd::Render(_)) | Ok(Cmd::Restore { .. }) => {}
                        Ok(other) => {
                            pending = Some(other);
                            break;
                        }
                        Err(_) => break,
                    }
                }
                send(Msg::Opening);
                shared.gen_cancel.store(true, Ordering::Relaxed);
                let Some(seg) = &seg else {
                    send(Msg::OpenFailed(path, "the analysis model is not available".into()));
                    continue;
                };
                match Document::open(&path, seg) {
                    Ok(d) => {
                        doc_id += 1;
                        let auto = auto_settings(&d.stats);
                        send(Msg::Opened {
                            path: path.clone(),
                            w: d.src.w,
                            h: d.src.h,
                            stats: Box::new(d.stats.clone()),
                            auto: Box::new(auto),
                            src: preview(&d.src, max_tex(&shared)),
                            overlay: overlay(&d.src, &d.masks),
                            backdrop: backdrop(&d.src),
                        });
                        doc = Some(d);
                    }
                    Err(e) => send(Msg::OpenFailed(path, format!("{e:#}"))),
                }
            }
            Cmd::Render(mut s) => {
                // Of a burst of slider changes only the last one is rendered.
                loop {
                    match crx.try_recv() {
                        Ok(Cmd::Render(n)) => s = n,
                        Ok(other) => {
                            pending = Some(other);
                            break;
                        }
                        Err(_) => break,
                    }
                }
                if let Some(d) = &doc {
                    let out = d.render(&s);
                    send(Msg::Rendered { img: preview(&out, max_tex(&shared)), backdrop: backdrop(&out), textured: d.generated.is_some() });
                }
            }
            Cmd::Restore { settings, variant } => {
                let mut found = None;
                if let Some(d) = doc.as_mut() {
                    if let Some(key) = cache::key(&d.path, &settings.model, variant.id) {
                        if let Some((out, tone, params, seconds)) = cache::load(&key) {
                            if d.restore_generated(out, &tone, settings.model.clone(), seconds) {
                                let _ = params;
                                found = Some((settings.model.clone(), seconds));
                            }
                        }
                    }
                }
                send(Msg::Restored(found));
            }
            Cmd::Generate(s, v, force) => {
                let Some(d) = &doc else { continue };
                if shared.busy_model.load(Ordering::SeqCst) {
                    send(Msg::Gen(GenState::Failed("The model is busy with another job.".into())));
                    continue;
                }
                if !force {
                    if let sysmem::Verdict::Low { need_gb, free_gb } = memory_verdict(&shared, &v) {
                        send(Msg::Gen(GenState::LowMemory { need_gb, free_gb }));
                        continue;
                    }
                }
                shared.busy_model.store(true, Ordering::SeqCst);
                shared.gen_cancel.store(false, Ordering::Relaxed);
                shared.mem_abort.store(false, Ordering::SeqCst);
                let req = d.gen_request(&s);
                let tag = GenTag { key: cache::key(&d.path, &s.model, v.id), tone: s.tone, source: d.path.clone() };
                let id = doc_id;
                let shared2 = shared.clone();
                let send2 = send.clone();
                let back = self_tx.clone();
                let ctx2 = ctx.clone();
                std::thread::Builder::new()
                    .name("verite-model".into())
                    .spawn(move || {
                        let res = (|| -> anyhow::Result<Generated> {
                            let _watch = MemWatch::start(&shared2, false);
                            let mut guard = shared2.worker.lock().unwrap();
                            ensure_worker(&mut guard, &v, &shared2.gen_cancel, &mut || send2(Msg::Gen(GenState::Loading)))?;
                            let w = guard.as_mut().unwrap();
                            let r = model::generate(req, w, &shared2.gen_cancel, &mut |p| send2(Msg::Gen(GenState::Progress(p))));
                            if r.is_err() {
                                // After an error or a stop the worker cannot be trusted; it restarts next time.
                                *guard = None;
                            }
                            r
                        })();
                        *shared2.model_used.lock().unwrap() = Instant::now();
                        shared2.busy_model.store(false, Ordering::SeqCst);
                        let _ = back.send(Cmd::GenFinished(id, res.map_err(|e| format!("{e:#}")), tag));
                        ctx2.request_repaint();
                    })
                    .ok();
            }
            Cmd::GenFinished(id, res, tag) => match res {
                Ok(g) => {
                    // Keep the result on disk so coming back to this photo, or exporting it in a
                    // batch, never runs the model again.
                    if let Some(key) = tag.key.clone() {
                        let (out, params, seconds) = (g.model_out.clone(), g.params.clone(), g.seconds);
                        std::thread::spawn(move || {
                            let _ = cache::store(&key, &tag.source, &out, &tag.tone, &params, seconds);
                        });
                    }
                    if id == doc_id {
                        if let Some(d) = doc.as_mut() {
                            let (seconds, params) = (g.seconds, g.params.clone());
                            d.set_generated(Some(g));
                            send(Msg::Gen(GenState::Done { seconds, params }));
                        }
                    }
                }
                Err(e) => {
                    if shared.mem_abort.swap(false, Ordering::SeqCst) {
                        send(Msg::Gen(GenState::OutOfMemory));
                    } else if shared.gen_cancel.load(Ordering::Relaxed) {
                        send(Msg::Gen(GenState::Cancelled));
                    } else {
                        send(Msg::Gen(GenState::Failed(e)));
                    }
                }
            },
            Cmd::CancelGenerate => shared.gen_cancel.store(true, Ordering::Relaxed),
            Cmd::Export { path, format, settings } => {
                if let Some(d) = &doc {
                    let out = d.render(&settings);
                    match save_image(&out, &path, format) {
                        Ok(()) => send(Msg::Exported(path)),
                        Err(e) => send(Msg::Error(format!("The photo could not be saved: {e:#}"))),
                    }
                }
            }
            Cmd::Batch(job) => {
                let Some(seg) = seg.clone() else { continue };
                if shared.busy_model.swap(true, Ordering::SeqCst) {
                    send(Msg::Error("The model is busy with another job. Try again when it finishes.".into()));
                    send(Msg::Batch(BatchState::Done { ok: 0, failed: vec![], cancelled: true, folder: None }));
                    continue;
                }
                shared.batch_cancel.store(false, Ordering::Relaxed);
                let shared2 = shared.clone();
                let send2 = send.clone();
                std::thread::Builder::new()
                    .name("verite-batch".into())
                    .spawn(move || {
                        shared2.mem_abort.store(false, Ordering::SeqCst);
                        batch(job, seg, &shared2, &send2);
                        *shared2.model_used.lock().unwrap() = Instant::now();
                        shared2.busy_model.store(false, Ordering::SeqCst);
                    })
                    .ok();
            }
            Cmd::CancelBatch => shared.batch_cancel.store(true, Ordering::Relaxed),
            Cmd::Install(v) => {
                shared.install_cancel.store(false, Ordering::Relaxed);
                let (stx, srx) = channel::<SetupEvent>();
                let cancel = shared.install_cancel.clone();
                std::thread::spawn(move || model::install(&v, stx, cancel));
                let send2 = send.clone();
                std::thread::spawn(move || {
                    for ev in srx {
                        let done = matches!(ev, SetupEvent::Done | SetupEvent::Failed(_));
                        send2(Msg::Setup(ev));
                        if done {
                            send2(Msg::Status(model::status(&v)));
                        }
                    }
                });
            }
            Cmd::CancelInstall => shared.install_cancel.store(true, Ordering::Relaxed),
            Cmd::Uninstall => {
                if shared.busy_model.load(Ordering::SeqCst) {
                    send(Msg::Error("The model cannot be removed while it is running.".into()));
                    continue;
                }
                *shared.worker.lock().unwrap() = None;
                match model::uninstall() {
                    Ok(()) => send(Msg::Status(Status::default())),
                    Err(e) => send(Msg::Error(format!("The model could not be removed: {e:#}"))),
                }
            }
            Cmd::RefreshStatus(v) => send(Msg::Status(model::status(&v))),
            Cmd::ClearCache => {
                match cache::clear() {
                    Ok(()) => send(Msg::CacheCleared),
                    Err(e) => send(Msg::Error(format!("{e:#}"))),
                }
            }
        }
    }
}

/// Gives the model's memory back when it has not been used for a while, or sooner when the Mac
/// is under memory pressure. The next run loads it again.
fn unload_idle_model(shared: &Shared) {
    if shared.busy_model.load(Ordering::SeqCst) {
        return;
    }
    let idle = shared.model_used.lock().map(|t| t.elapsed()).unwrap_or_default();
    let Ok(mut g) = shared.worker.try_lock() else { return };
    if g.is_none() {
        return;
    }
    let pressed = sysmem::read().map(|m| m.pressure >= sysmem::Pressure::Warn).unwrap_or(false);
    if idle >= IDLE_UNLOAD || (pressed && idle >= std::time::Duration::from_secs(8)) {
        if let Some(w) = g.take() {
            w.stop();
        }
    }
}

/// Starts the worker if there is none, or if it was started for another model variant.
fn ensure_worker(slot: &mut Option<Worker>, v: &Variant, cancel: &AtomicBool, on_loading: &mut dyn FnMut()) -> anyhow::Result<()> {
    let reuse = match slot.as_mut() {
        Some(w) => w.variant.id == v.id && w.alive(),
        None => false,
    };
    if !reuse {
        *slot = None;
        on_loading();
        *slot = Some(Worker::start(v, cancel)?);
    }
    Ok(())
}

/// `<dir>/<stem><suffix>.<ext>`, numbered if that file already exists. Exports never overwrite.
pub fn output_path(src: &Path, dir: Option<&Path>, suffix: &str, fmt: ExportFormat, taken: &[PathBuf]) -> PathBuf {
    let stem = src.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "photo".into());
    let dir = dir.map(|d| d.to_path_buf()).or_else(|| src.parent().map(|p| p.to_path_buf())).unwrap_or_default();
    let mut out = dir.join(format!("{stem}{suffix}.{}", fmt.ext()));
    let mut n = 2;
    while out.exists() || taken.contains(&out) || out == src {
        out = dir.join(format!("{stem}{suffix}-{n}.{}", fmt.ext()));
        n += 1;
    }
    out
}

fn batch(job: BatchJob, seg: Arc<Segmenter>, shared: &Arc<Shared>, send: &dyn Fn(Msg)) {
    let mut ok = 0usize;
    let mut failed: Vec<(String, String)> = vec![];
    let mut cancelled = false;
    let total = job.items.len().max(1);
    let folder = job.items.first().and_then(|i| i.out.parent().map(|p| p.to_path_buf()));
    for (pos, item) in job.items.iter().enumerate() {
        if shared.batch_cancel.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }
        let name = item.src.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let stage = |s: &str, part: f32| {
            send(Msg::Batch(BatchState::Progress { pos, index: item.index, name: name.clone(), stage: s.to_string(), frac: (pos as f32 + part.clamp(0.0, 1.0)) / total as f32 }))
        };
        stage("Analyzing", 0.02);
        let res = (|| -> anyhow::Result<PathBuf> {
            let mut doc = Document::open(&item.src, &seg)?;
            let mut s = item.look.resolve(&doc.stats);
            s.model.scene = item.scene.clone();
            if let Some(seed) = item.seed {
                s.model.seed = seed;
            }
            let s = s.effective();
            let wants_texture = s.texture.skin > 0.0 || s.texture.hair > 0.0 || s.texture.rest > 0.0;
            if job.use_model && wants_texture {
                let key = cache::key(&item.src, &s.model, job.variant.id);
                let cached = key.as_deref().and_then(cache::load);
                let restored = match cached {
                    Some((out, tone, _, seconds)) => doc.restore_generated(out, &tone, s.model.clone(), seconds),
                    None => false,
                };
                if !restored {
                    if let sysmem::Verdict::Low { need_gb, free_gb } = memory_verdict(shared, &job.variant) {
                        anyhow::bail!("{} Close a large app and export again.", low_memory_text(need_gb, free_gb));
                    }
                    let _watch = MemWatch::start(shared, true);
                    let mut guard = shared.worker.lock().unwrap();
                    ensure_worker(&mut guard, &job.variant, &shared.batch_cancel, &mut || stage("Loading the model", 0.05))?;
                    let w = guard.as_mut().unwrap();
                    let req = doc.gen_request(&s);
                    let r = model::generate(req, w, &shared.batch_cancel, &mut |p| {
                        let part = (p.tile as f32 + p.step as f32 / p.steps.max(1) as f32) / p.tiles.max(1) as f32;
                        stage(&format!("Retexturing · tile {} of {}", p.tile + 1, p.tiles), 0.1 + 0.8 * part)
                    });
                    match r {
                        Ok(g) => {
                            if let Some(k) = &key {
                                let _ = cache::store(k, &item.src, &g.model_out, &s.tone, &g.params, g.seconds);
                            }
                            doc.set_generated(Some(g));
                        }
                        Err(e) => {
                            *guard = None;
                            return Err(e);
                        }
                    }
                }
            }
            stage("Saving", 0.94);
            let out = doc.render(&s);
            save_image(&out, &item.out, job.format)?;
            Ok(item.out.clone())
        })();
        match res {
            Ok(p) => {
                ok += 1;
                send(Msg::Batch(BatchState::ItemDone { index: item.index, result: Ok(p) }));
            }
            Err(e) => {
                if shared.mem_abort.swap(false, Ordering::SeqCst) {
                    // Stopped by the memory watch: this photo and the ones after it wait for
                    // another try; nothing is retried on a Mac that is already short of memory.
                    shared.batch_cancel.store(false, Ordering::Relaxed);
                    for rest in &job.items[pos..] {
                        let n = rest.src.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                        failed.push((n, OUT_OF_MEMORY.to_string()));
                        send(Msg::Batch(BatchState::ItemDone { index: rest.index, result: Err(OUT_OF_MEMORY.to_string()) }));
                    }
                    break;
                }
                if shared.batch_cancel.load(Ordering::Relaxed) {
                    cancelled = true;
                    break;
                }
                let msg = format!("{e:#}");
                failed.push((name.clone(), msg.clone()));
                send(Msg::Batch(BatchState::ItemDone { index: item.index, result: Err(msg) }));
            }
        }
    }
    send(Msg::Batch(BatchState::Done { ok, failed, cancelled, folder }));
}
