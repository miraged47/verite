//! Gömülü model: kurulum (kendi Python ortamı + ağırlıklar) ve model işçisinin yönetimi.
//!
//! Model Z-Image Turbo'dur ve Apple Silicon'da MLX üzerinde (mlx-gen) çalışır. Her şey
//! uygulamanın kendi veri klasöründe durur; sistemdeki Python'a ya da başka bir kuruluma
//! dokunulmaz. Kurulum bir kez ağ ister, sonrası çevrimdışıdır.

use crate::img::Rgb;
use crate::pipeline::{strength_for, GenRequest, Generated, TOTAL_STEPS};
use crate::tiles;
use anyhow::{anyhow, bail, Context, Result};
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const WORKER_PY: &str = include_str!("../../assets/worker.py");
/// macOS (Apple Silicon) için sabitlenmiş Python paketleri.
pub const REQUIREMENTS_MACOS: &str = include_str!("../../assets/requirements-macos.txt");
pub const PYTHON_VERSION: &str = "3.12";

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Variant {
    pub id: &'static str,
    pub repo: &'static str,
    pub label: &'static str,
    pub bytes: u64,
    pub files: &'static [&'static str],
}

const FILES_8: &[&str] = &[
    "text_encoder/0.safetensors",
    "text_encoder/1.safetensors",
    "text_encoder/model.safetensors.index.json",
    "tokenizer/tokenizer.json",
    "tokenizer/tokenizer_config.json",
    "transformer/0.safetensors",
    "transformer/1.safetensors",
    "transformer/2.safetensors",
    "transformer/3.safetensors",
    "transformer/model.safetensors.index.json",
    "vae/0.safetensors",
    "vae/model.safetensors.index.json",
];
const FILES_4: &[&str] = &[
    "text_encoder/0.safetensors",
    "text_encoder/1.safetensors",
    "text_encoder/model.safetensors.index.json",
    "tokenizer/tokenizer.json",
    "tokenizer/tokenizer_config.json",
    "transformer/0.safetensors",
    "transformer/1.safetensors",
    "transformer/model.safetensors.index.json",
    "vae/0.safetensors",
    "vae/model.safetensors.index.json",
];

pub const VARIANTS: [Variant; 2] = [
    Variant {
        id: "q8",
        repo: "AbstractFramework/z-image-turbo-8bit",
        label: "Best quality · 8-bit weights, 11 GB",
        bytes: 10_992_100_633,
        files: FILES_8,
    },
    Variant {
        id: "q4",
        repo: "AbstractFramework/z-image-turbo-4bit",
        label: "Smaller · 4-bit weights, 5.9 GB",
        bytes: 5_902_984_002,
        files: FILES_4,
    },
];

pub fn variant(id: &str) -> Variant {
    VARIANTS.iter().copied().find(|v| v.id == id).unwrap_or(VARIANTS[0])
}

#[derive(Clone, Debug)]
pub struct Paths {
    pub data: PathBuf,
    pub env: PathBuf,
    pub hf: PathBuf,
    pub work: PathBuf,
    pub logs: PathBuf,
}

/// Name of the data folder while the app was called Ham.
const OLD_DATA_NAME: &str = "Ham";

fn default_data_dirs() -> (PathBuf, PathBuf) {
    let home = std::env::var("HOME").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from("."));
    if cfg!(target_os = "macos") {
        let base = home.join("Library/Application Support");
        (base.join("Verite"), base.join(OLD_DATA_NAME))
    } else {
        let base = home.join(".local/share");
        (base.join("verite"), base.join("ham"))
    }
}

/// The app's data folder: `~/Library/Application Support/Verite` on macOS.
pub fn paths() -> Paths {
    let data = if let Ok(p) = std::env::var("VERITE_DATA_DIR") {
        PathBuf::from(p)
    } else {
        let (new, old) = default_data_dirs();
        // If the one-time move could not be done, keep working from the old folder.
        if !new.exists() && old.is_dir() {
            old
        } else {
            new
        }
    };
    Paths { env: data.join("env"), hf: data.join("hf"), work: data.join("work"), logs: data.join("logs"), data }
}

/// Moves the data folder of the app's former name to the current one, once. Call before
/// anything else touches the data folder. Returns true when a move happened.
pub fn migrate_data_dir() -> bool {
    if std::env::var("VERITE_DATA_DIR").is_ok() {
        return false;
    }
    let (new, old) = default_data_dirs();
    migrate_from(&old, &new).unwrap_or(false)
}

/// The move itself: rename the folder, then repair what remembers the old location (the Python
/// environment stores absolute paths) and rename files that carried the old name. The model
/// weights move with the folder, so nothing is downloaded again.
pub fn migrate_from(old: &Path, new: &Path) -> std::io::Result<bool> {
    if new.exists() || !old.is_dir() {
        return Ok(false);
    }
    if let Some(parent) = new.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::rename(old, new)?;
    let (old_s, new_s) = (old.to_string_lossy().to_string(), new.to_string_lossy().to_string());

    // pyvenv.cfg records where the interpreter lives.
    let cfg = new.join("env/pyvenv.cfg");
    if let Ok(text) = std::fs::read_to_string(&cfg) {
        if text.contains(&old_s) {
            let _ = std::fs::write(&cfg, text.replace(&old_s, &new_s));
        }
    }
    // Links that point into the old folder by absolute path.
    for dir in ["env", "env/bin", "python"] {
        retarget_links(&new.join(dir), &old_s, &new_s, 2);
    }
    // Files named after the old app.
    let _ = std::fs::rename(new.join("env/.ham-env"), new.join("env/.verite-env"));
    let _ = std::fs::rename(new.join("tercihler.json"), new.join("preferences.json"));
    let _ = std::fs::rename(new.join("session.hamproject"), new.join(format!("session.{}", crate::project::EXT)));
    if let Ok(rd) = std::fs::read_dir(new.join("presets")) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == crate::presets::OLD_EXT) {
                let _ = std::fs::rename(&p, p.with_extension(crate::presets::EXT));
            }
        }
    }
    Ok(true)
}

/// Re-points symbolic links under `dir` whose absolute target starts with `old`.
fn retarget_links(dir: &Path, old: &str, new: &str, depth: u32) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(meta) = std::fs::symlink_metadata(&p) else { continue };
        if meta.file_type().is_symlink() {
            if let Ok(target) = std::fs::read_link(&p) {
                let t = target.to_string_lossy().to_string();
                if t.starts_with(old) {
                    let fixed = format!("{new}{}", &t[old.len()..]);
                    #[cfg(unix)]
                    {
                        let _ = std::fs::remove_file(&p);
                        let _ = std::os::unix::fs::symlink(&fixed, &p);
                    }
                    #[cfg(not(unix))]
                    let _ = fixed;
                }
            }
        } else if meta.is_dir() && depth > 0 {
            retarget_links(&p, old, new, depth - 1);
        }
    }
}

impl Paths {
    pub fn python(&self) -> PathBuf {
        self.env.join("bin/python")
    }
    pub fn worker_py(&self) -> PathBuf {
        self.data.join("worker.py")
    }
    pub fn marker(&self) -> PathBuf {
        self.env.join(".verite-env")
    }
    pub fn repo_dir(&self, v: &Variant) -> PathBuf {
        self.hf.join("hub").join(format!("models--{}", v.repo.replace('/', "--")))
    }
    pub fn setup_log(&self) -> PathBuf {
        self.logs.join("kurulum.log")
    }
    pub fn worker_log(&self) -> PathBuf {
        self.logs.join("model.log")
    }
}

/// Paketle gelen `uv` aracının yolu.
pub fn uv_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("VERITE_UV") {
        return Some(PathBuf::from(p));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            // Verite.app/Contents/MacOS/verite → Verite.app/Contents/Resources/bin/uv
            let cand = [dir.join("../Resources/bin/uv"), dir.join("uv"), dir.join("bin/uv")];
            for c in cand {
                if c.is_file() {
                    return Some(c);
                }
            }
        }
    }
    None
}

fn requirements_text() -> String {
    if let Ok(p) = std::env::var("VERITE_REQUIREMENTS") {
        if let Ok(s) = std::fs::read_to_string(p) {
            return s;
        }
    }
    REQUIREMENTS_MACOS.to_string()
}

fn fingerprint(s: &str) -> String {
    // FNV-1a: ortamın hangi paket listesiyle kurulduğunu izlemek için.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Status {
    pub env_ready: bool,
    pub model_ready: bool,
}

impl Status {
    pub fn ready(&self) -> bool {
        self.env_ready && self.model_ready
    }
}

fn dir_size(p: &Path) -> u64 {
    let mut total = 0u64;
    if let Ok(rd) = std::fs::read_dir(p) {
        for e in rd.flatten() {
            let path = e.path();
            if let Ok(md) = std::fs::symlink_metadata(&path) {
                if md.is_dir() {
                    total += dir_size(&path);
                } else if md.is_file() {
                    total += md.len();
                }
            }
        }
    }
    total
}

/// Bir model deposunun eksiksiz inip inmediğine bakar; inmişse anlık görüntü klasörünü döndürür.
pub fn snapshot_dir(p: &Paths, v: &Variant) -> Option<PathBuf> {
    let snaps = p.repo_dir(v).join("snapshots");
    let rd = std::fs::read_dir(&snaps).ok()?;
    for e in rd.flatten() {
        let dir = e.path();
        if !dir.is_dir() {
            continue;
        }
        let ok = v.files.iter().all(|f| std::fs::metadata(dir.join(f)).map(|m| m.is_file() && m.len() > 0).unwrap_or(false));
        if ok {
            return Some(dir);
        }
    }
    None
}

pub fn status(v: &Variant) -> Status {
    let p = paths();
    let env_ready = p.python().exists()
        && std::fs::read_to_string(p.marker()).map(|s| s.trim() == fingerprint(&requirements_text())).unwrap_or(false);
    let model_ready = snapshot_dir(&p, v).is_some();
    Status { env_ready, model_ready }
}

#[derive(Clone, Debug)]
pub enum SetupEvent {
    /// Yeni aşama başladı (kullanıcıya gösterilen başlık).
    Stage(String),
    /// Araç çıktısından bir satır.
    Line(String),
    /// Ağırlık indirme ilerlemesi (0..1).
    Progress(f32),
    Done,
    Failed(String),
}

fn base_env(cmd: &mut Command, p: &Paths) {
    cmd.env("HF_HOME", &p.hf)
        .env("HF_HUB_DISABLE_TELEMETRY", "1")
        .env("PYTHONUNBUFFERED", "1")
        .env("PYTHONNOUSERSITE", "1")
        .env("UV_CACHE_DIR", p.data.join("uv-cache"))
        .env("UV_PYTHON_INSTALL_DIR", p.data.join("python"))
        .env("UV_NO_CONFIG", "1")
        .env("UV_NO_PROGRESS", "1")
        .env_remove("PYTHONPATH")
        .env_remove("PYTHONHOME")
        .env_remove("VIRTUAL_ENV")
        .env_remove("CONDA_PREFIX");
}

/// Bir komutu çalıştırır, çıktısını satır satır iletir ve günlüğe yazar.
fn run_logged(mut cmd: Command, tx: &Sender<SetupEvent>, log: &Path, cancel: &AtomicBool, poll: &mut dyn FnMut()) -> Result<()> {
    let line = format!("$ {:?}", cmd);
    append_log(log, &line);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().with_context(|| format!("could not run: {line}"))?;
    let (ltx, lrx) = channel::<String>();
    let mut threads = vec![];
    if let Some(o) = child.stdout.take() {
        let t = ltx.clone();
        threads.push(std::thread::spawn(move || pump(o, t)));
    }
    if let Some(e) = child.stderr.take() {
        let t = ltx.clone();
        threads.push(std::thread::spawn(move || pump(e, t)));
    }
    drop(ltx);
    let mut tail: Vec<String> = vec![];
    let status = loop {
        while let Ok(l) = lrx.try_recv() {
            append_log(log, &l);
            let _ = tx.send(SetupEvent::Line(l.clone()));
            tail.push(l);
            if tail.len() > 30 {
                tail.remove(0);
            }
        }
        poll();
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("setup was stopped");
        }
        match child.try_wait()? {
            Some(st) => break st,
            None => std::thread::sleep(Duration::from_millis(150)),
        }
    };
    for t in threads {
        let _ = t.join();
    }
    while let Ok(l) = lrx.try_recv() {
        append_log(log, &l);
        tail.push(l);
    }
    if !status.success() {
        let n = tail.len().saturating_sub(12);
        bail!("command failed ({}):\n{}", status, tail[n..].join("\n"));
    }
    Ok(())
}

/// Satırları okur; `\r` ile güncellenen ilerleme çubukları da satır sayılır.
fn pump(r: impl std::io::Read, tx: Sender<String>) {
    let mut rd = BufReader::new(r);
    let mut buf: Vec<u8> = vec![];
    loop {
        buf.clear();
        match rd.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let s = String::from_utf8_lossy(&buf);
                if let Some(last) = s.split('\r').map(|p| p.trim()).filter(|p| !p.is_empty()).last() {
                    if tx.send(last.to_string()).is_err() {
                        break;
                    }
                }
            }
        }
    }
}

fn append_log(path: &Path, line: &str) {
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{line}");
    }
}

/// Kurulum: Python ortamı + paketler + model ağırlıkları. Eksik olan adımlar yapılır.
pub fn install(v: &Variant, tx: Sender<SetupEvent>, cancel: Arc<AtomicBool>) {
    let r = install_inner(v, &tx, &cancel);
    match r {
        Ok(()) => {
            let _ = tx.send(SetupEvent::Done);
        }
        Err(e) => {
            append_log(&paths().setup_log(), &format!("HATA: {e:#}"));
            let _ = tx.send(SetupEvent::Failed(format!("{e:#}")));
        }
    }
}

fn install_inner(v: &Variant, tx: &Sender<SetupEvent>, cancel: &AtomicBool) -> Result<()> {
    let p = paths();
    std::fs::create_dir_all(&p.data)?;
    std::fs::create_dir_all(&p.logs)?;
    let log = p.setup_log();
    append_log(&log, &format!("=== kurulum başladı: {} ===", v.repo));
    std::fs::write(p.worker_py(), WORKER_PY)?;
    let reqs = requirements_text();
    let st = status(v);

    if !st.env_ready {
        let uv = uv_path().ok_or_else(|| anyhow!("the bundled 'uv' tool is missing from the app"))?;
        let _ = tx.send(SetupEvent::Stage("Preparing the Python environment".into()));
        if p.env.exists() {
            std::fs::remove_dir_all(&p.env).ok();
        }
        let mut c = Command::new(&uv);
        base_env(&mut c, &p);
        c.args(["venv", "--python", PYTHON_VERSION, "--python-preference", "only-managed"]).arg(&p.env);
        run_logged(c, tx, &log, cancel, &mut || {})?;

        let _ = tx.send(SetupEvent::Stage("Installing the model runtime (about 700 MB)".into()));
        let req_path = p.data.join("requirements.txt");
        std::fs::write(&req_path, &reqs)?;
        let mut c = Command::new(&uv);
        base_env(&mut c, &p);
        c.args(["pip", "install", "--no-deps", "--python"]).arg(p.python()).arg("-r").arg(&req_path);
        run_logged(c, tx, &log, cancel, &mut || {})?;
        // Ortam gerçekten çalışıyor mu? (MLX ve mlx-gen içe aktarılabiliyor mu)
        let _ = tx.send(SetupEvent::Stage("Verifying the installation".into()));
        let mut c = Command::new(p.python());
        base_env(&mut c, &p);
        c.args(["-c", "import mlx.core, mflux; from mflux.models.z_image.variants.z_image import ZImage; print('mlx-gen hazır')"]);
        run_logged(c, tx, &log, cancel, &mut || {})?;
        std::fs::write(p.marker(), fingerprint(&reqs))?;
    }

    if snapshot_dir(&p, v).is_none() {
        let _ = tx.send(SetupEvent::Stage(format!("Downloading model weights ({:.1} GB)", v.bytes as f64 / 1e9)));
        // `mlxgen download` ile aynı giriş noktası; yolunda boşluk olan klasörlerde betik
        // başlığına (shebang) bağlı kalmamak için doğrudan Python üzerinden çağrılır.
        let mut c = Command::new(p.python());
        base_env(&mut c, &p);
        c.args(["-c", "from mflux.cli.mlx_gen import main; main()", "download", "--model", v.repo]);
        // İlerleme: indirme klasörünün büyümesi. (Büyük dosyalar ortak bir blob deposunda
        // durduğu için tek tek dosyalara değil klasörün toplamına bakılır.)
        let other: u64 = VARIANTS.iter().filter(|o| o.id != v.id && snapshot_dir(&p, o).is_some()).map(|o| o.bytes).sum();
        let hf = p.hf.clone();
        let total = v.bytes as f32;
        let txp = tx.clone();
        let mut last = Instant::now() - Duration::from_secs(5);
        run_logged(c, tx, &log, cancel, &mut || {
            if last.elapsed() > Duration::from_millis(900) {
                last = Instant::now();
                let have = dir_size(&hf).saturating_sub(other);
                let _ = txp.send(SetupEvent::Progress((have as f32 / total).clamp(0.0, 0.99)));
            }
        })?;
        if snapshot_dir(&p, v).is_none() {
            bail!("the download finished but model files seem to be missing: {}", p.repo_dir(v).display());
        }
    }
    let _ = tx.send(SetupEvent::Progress(1.0));
    append_log(&log, "=== kurulum tamam ===");
    Ok(())
}

/// Ortamı ve inen ağırlıkları siler.
pub fn uninstall() -> Result<()> {
    let p = paths();
    for d in [&p.env, &p.hf, &p.work, &p.data.join("uv-cache"), &p.data.join("python")] {
        if d.exists() {
            std::fs::remove_dir_all(d).with_context(|| format!("silinemedi: {}", d.display()))?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------
// İşçi
// ---------------------------------------------------------------------------------------

pub struct Worker {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<Value>,
    stderr_tail: Arc<Mutex<Vec<String>>>,
    pub variant: Variant,
    pub load_seconds: f32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct GenProgress {
    pub tile: usize,
    pub tiles: usize,
    pub step: usize,
    pub steps: usize,
    /// Model belleğe yükleniyor (ilk çalıştırma).
    pub loading: bool,
}

impl Worker {
    /// İşçiyi başlatır ve modelin belleğe yüklenmesini bekler.
    pub fn start(v: &Variant, cancel: &AtomicBool) -> Result<Worker> {
        let p = paths();
        std::fs::create_dir_all(&p.work)?;
        std::fs::create_dir_all(&p.logs)?;
        std::fs::write(p.worker_py(), WORKER_PY)?;
        let python = std::env::var("VERITE_PYTHON").map(PathBuf::from).unwrap_or_else(|_| p.python());
        if !python.exists() {
            bail!("the model is not installed (no Python environment)");
        }
        let mut cmd = Command::new(&python);
        base_env(&mut cmd, &p);
        cmd.arg("-u").arg(p.worker_py()).args(["--model", v.repo]);
        cmd.env("HF_HUB_OFFLINE", "1");
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        // Günlük sınırsız büyümesin.
        if std::fs::metadata(p.worker_log()).map(|m| m.len() > 2_000_000).unwrap_or(false) {
            let _ = std::fs::write(p.worker_log(), "");
        }
        append_log(&p.worker_log(), &format!("=== işçi başlıyor: {:?} ===", cmd));
        let mut child = cmd.spawn().with_context(|| format!("could not start the model worker: {}", python.display()))?;
        let stdin = child.stdin.take().ok_or_else(|| anyhow!("could not open the worker input"))?;
        let stdout = child.stdout.take().ok_or_else(|| anyhow!("could not open the worker output"))?;
        let stderr = child.stderr.take().ok_or_else(|| anyhow!("could not open the worker error output"))?;
        let (tx, rx) = channel::<Value>();
        let log = p.worker_log();
        let log2 = log.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(|l| l.ok()) {
                append_log(&log, &format!("> {line}"));
                if let Ok(v) = serde_json::from_str::<Value>(&line) {
                    if tx.send(v).is_err() {
                        break;
                    }
                }
            }
        });
        let tail = Arc::new(Mutex::new(Vec::<String>::new()));
        let tail2 = tail.clone();
        std::thread::spawn(move || {
            let (ltx, lrx) = channel::<String>();
            std::thread::spawn(move || pump(stderr, ltx));
            for l in lrx {
                append_log(&log2, &l);
                let mut t = tail2.lock().unwrap();
                t.push(l);
                if t.len() > 40 {
                    t.remove(0);
                }
            }
        });
        let mut w = Worker { child, stdin, rx, stderr_tail: tail, variant: *v, load_seconds: 0.0 };
        // Model yüklenene kadar bekle.
        let t0 = Instant::now();
        loop {
            match w.next_event(cancel)? {
                Some(ev) => match ev["event"].as_str().unwrap_or("") {
                    "ready" => break,
                    "fatal" => {
                        let msg = ev["message"].as_str().unwrap_or("unknown error").to_string();
                        let _ = w.child.kill();
                        bail!("the model could not be loaded: {msg}");
                    }
                    _ => {}
                },
                None => {
                    let tail = w.tail_text();
                    bail!("the model worker quit unexpectedly.\n{tail}");
                }
            }
        }
        w.load_seconds = t0.elapsed().as_secs_f32();
        Ok(w)
    }

    fn tail_text(&self) -> String {
        let t = self.stderr_tail.lock().unwrap();
        let n = t.len().saturating_sub(10);
        t[n..].join("\n")
    }

    /// Sıradaki olayı bekler. İşçi kapandıysa `None`.
    fn next_event(&mut self, cancel: &AtomicBool) -> Result<Option<Value>> {
        loop {
            match self.rx.recv_timeout(Duration::from_millis(200)) {
                Ok(v) => return Ok(Some(v)),
                Err(RecvTimeoutError::Timeout) => {
                    if cancel.load(Ordering::Relaxed) {
                        let _ = self.child.kill();
                        let _ = self.child.wait();
                        bail!("stopped");
                    }
                    if let Ok(Some(_)) = self.child.try_wait() {
                        // Kapanmış olabilir ama kuyrukta olay kalmış olabilir.
                        if let Ok(v) = self.rx.recv_timeout(Duration::from_millis(300)) {
                            return Ok(Some(v));
                        }
                        return Ok(None);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return Ok(None),
            }
        }
    }

    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Tek bir karoyu modelden geçirir.
    #[allow(clippy::too_many_arguments)]
    pub fn generate_tile(
        &mut self,
        id: usize,
        input: &Path,
        output: &Path,
        prompt: &str,
        w: usize,
        h: usize,
        steps: usize,
        seed: u32,
        cancel: &AtomicBool,
        on_step: &mut dyn FnMut(usize, usize),
    ) -> Result<f32> {
        let job = serde_json::json!({
            "cmd": "gen", "id": id, "image": input, "out": output, "prompt": prompt,
            "width": w, "height": h, "steps": TOTAL_STEPS, "strength": strength_for(steps), "seed": seed,
        });
        let line = serde_json::to_string(&job)?;
        append_log(&paths().worker_log(), &format!("< {line}"));
        writeln!(self.stdin, "{line}").context("could not send the job to the model worker")?;
        self.stdin.flush().ok();
        loop {
            let ev = match self.next_event(cancel)? {
                Some(ev) => ev,
                None => bail!("the model worker quit during the job (the Mac may have run out of memory).\n{}", self.tail_text()),
            };
            if ev["id"].as_u64() != Some(id as u64) && ev["event"] != "fatal" {
                continue;
            }
            match ev["event"].as_str().unwrap_or("") {
                "step" => {
                    // mlx-gen adımı çalışan dilime göre bildirir (ör. 3 adımın 2.'si).
                    let tot = ev["total"].as_u64().unwrap_or(steps as u64).max(1) as usize;
                    let st = (ev["step"].as_u64().unwrap_or(0) as usize).min(tot);
                    on_step(st, tot);
                }
                "done" => return Ok(ev["seconds"].as_f64().unwrap_or(0.0) as f32),
                "error" | "fatal" => bail!("model error: {}", ev["message"].as_str().unwrap_or("unknown error")),
                _ => {}
            }
        }
    }

    pub fn stop(mut self) {
        let _ = writeln!(self.stdin, "{{\"cmd\":\"quit\"}}");
        let _ = self.stdin.flush();
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(3) {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Bütün karoları modelden geçirir ve sonucu birleştirir.
pub fn generate(req: GenRequest, worker: &mut Worker, cancel: &AtomicBool, progress: &mut dyn FnMut(GenProgress)) -> Result<Generated> {
    let t0 = Instant::now();
    let p = paths();
    let run_dir = p.work.join(format!("run-{}", std::process::id()));
    if run_dir.exists() {
        std::fs::remove_dir_all(&run_dir).ok();
    }
    std::fs::create_dir_all(&run_dir)?;
    let steps = req.steps;
    let n = req.jobs.len();
    let mut results: Vec<Rgb> = Vec::with_capacity(n);
    let outcome = (|| -> Result<()> {
        for (i, job) in req.jobs.iter().enumerate() {
            progress(GenProgress { tile: i, tiles: n, step: 0, steps, loading: false });
            let tin = run_dir.join(format!("in_{i:03}.png"));
            let tout = run_dir.join(format!("out_{i:03}.png"));
            tiles::extract(&req.model_in, &job.tile).save_png8_plain(&tin)?;
            let seed = req.params.seed.wrapping_add(i as u32);
            worker.generate_tile(i + 1, &tin, &tout, &job.prompt, job.tile.w, job.tile.h, steps, seed, cancel, &mut |st, tot| {
                progress(GenProgress { tile: i, tiles: n, step: st, steps: tot, loading: false })
            })?;
            let r = Rgb::load(&tout).with_context(|| format!("could not read the model output: {}", tout.display()))?;
            if (r.w, r.h) != (job.tile.w, job.tile.h) {
                bail!("the model returned a {2}x{3} image instead of {0}x{1}", job.tile.w, job.tile.h, r.w, r.h);
            }
            results.push(r);
        }
        Ok(())
    })();
    std::fs::remove_dir_all(&run_dir).ok();
    outcome?;
    let tile_list: Vec<_> = req.jobs.iter().map(|j| j.tile).collect();
    let model_out = tiles::assemble(req.width, req.height, &tile_list, &results, Some(&req.model_in));
    Ok(Generated::new(req.model_in, model_out, req.params, t0.elapsed().as_secs_f32()))
}

#[cfg(all(test, unix))]
mod migrate_tests {
    use super::*;

    #[test]
    fn the_old_data_folder_moves_and_keeps_working() {
        let tmp = std::env::temp_dir().join(format!("verite-migrate-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let (old, new) = (tmp.join("Application Support/Ham"), tmp.join("Application Support/Verite"));
        std::fs::create_dir_all(old.join("env/bin")).unwrap();
        std::fs::create_dir_all(old.join("python/cpython-3.12/bin")).unwrap();
        std::fs::create_dir_all(old.join("presets")).unwrap();
        std::fs::create_dir_all(old.join("hf/hub")).unwrap();
        let real = old.join("python/cpython-3.12/bin/python3.12");
        std::fs::write(&real, "interpreter").unwrap();
        std::os::unix::fs::symlink(&real, old.join("env/bin/python")).unwrap();
        std::os::unix::fs::symlink("python", old.join("env/bin/python3")).unwrap();
        std::fs::write(old.join("env/pyvenv.cfg"), format!("home = {}\nversion_info = 3.12.8\n", real.parent().unwrap().display())).unwrap();
        std::fs::write(old.join("env/.ham-env"), "abc").unwrap();
        std::fs::write(old.join("tercihler.json"), "{}").unwrap();
        std::fs::write(old.join("session.hamproject"), "{}").unwrap();
        std::fs::write(old.join("presets/Warm.hampreset"), "{}").unwrap();
        std::fs::write(old.join("hf/hub/weights.bin"), "11 GB").unwrap();

        assert!(migrate_from(&old, &new).unwrap());
        assert!(!old.exists() && new.is_dir());
        // The interpreter is reachable through the environment again.
        assert_eq!(std::fs::read_to_string(new.join("env/bin/python")).unwrap(), "interpreter");
        assert_eq!(std::fs::read_to_string(new.join("env/bin/python3")).unwrap(), "interpreter");
        let cfg = std::fs::read_to_string(new.join("env/pyvenv.cfg")).unwrap();
        assert!(cfg.contains("/Verite/python/") && !cfg.contains("/Ham/"), "{cfg}");
        // Weights travelled with the folder; files named after the old app were renamed.
        assert!(new.join("hf/hub/weights.bin").is_file());
        assert!(new.join("env/.verite-env").is_file());
        assert!(new.join("preferences.json").is_file());
        assert!(new.join("session.veriteproject").is_file());
        assert!(new.join("presets/Warm.veritepreset").is_file());
        // A second call has nothing to do and touches nothing.
        assert!(!migrate_from(&old, &new).unwrap());
        std::fs::remove_dir_all(&tmp).ok();
    }
}
