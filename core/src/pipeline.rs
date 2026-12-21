//! Bütün akış: yükleme (8 bit kaynakta bit derinliği genişletme) → analiz → (isteğe bağlı yerel
//! ışık onarımı) → modelle cilt ve saçın yeniden üretimi → ton onarımı (telafi, gölge, gama,
//! kontrast) → cilde doku ekleme → telefon kamerası. Varsayılan ayarlarda kare soldurulmaz; ton
//! aralığı kaynakla aynıdır.

use crate::analyze::{measure, Stats};
use crate::camera::{apply_camera, CameraParams};
use crate::img::Rgb;
use crate::repair::{apply_repair, tone_ref, RepairParams, ToneRef};
use crate::seg::{Masks, Segmenter};
use crate::skin::{apply_skin, skin_field, SkinField, SkinParams};
use crate::texture::{apply_regen, extract_regen, Regen, TextureParams};
use crate::tiles::{self, Tile};
use crate::tone::{apply_tone, ToneParams};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelParams {
    /// Yeniden üretim gücü, 0..1 (modelin görüntüyü ne kadar özgürce yeniden çizeceği).
    pub regen: f32,
    pub seed: u32,
    /// İsteğe bağlı kısa sahne tarifi (İngilizce daha iyi sonuç verir).
    pub scene: String,
}

impl Default for ModelParams {
    fn default() -> Self {
        Self { regen: 0.5, seed: 7, scene: String::new() }
    }
}

/// Bölüm anahtarları: kapalı bir bölümün ayarları saklanır ama uygulanmaz (önce/sonra
/// karşılaştırması için).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sections {
    pub retexture: bool,
    pub skin_finish: bool,
    pub pores: bool,
    pub tone: bool,
    pub camera: bool,
    pub fade: bool,
}

impl Default for Sections {
    fn default() -> Self {
        Self { retexture: true, skin_finish: true, pores: true, tone: true, camera: true, fade: true }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct Settings {
    pub tone: ToneParams,
    pub texture: TextureParams,
    pub camera: CameraParams,
    pub model: ModelParams,
    #[serde(default)]
    pub skin: SkinParams,
    #[serde(default)]
    pub repair: RepairParams,
    #[serde(default)]
    pub on: Sections,
}

impl Settings {
    /// Kapalı bölümleri etkisiz hale getirilmiş ayarlar: işleme her zaman bununla yapılır.
    pub fn effective(&self) -> Settings {
        let mut s = self.clone();
        if !s.on.retexture {
            s.texture.skin = 0.0;
            s.texture.hair = 0.0;
            s.texture.rest = 0.0;
        }
        if !s.on.skin_finish {
            s.tone.shine = 0.0;
            s.tone.fullness = 0.0;
            s.tone.face_light = 0.0;
        }
        if !s.on.pores {
            s.skin.amount = 0.0;
        }
        if !s.on.tone {
            s.repair = RepairParams::default();
        }
        if !s.on.camera {
            s.camera = CameraParams { softness: 0.0, noise: 0.0, fringe: 0.0, vignette: 0.0, seed: s.camera.seed };
        }
        if !s.on.fade {
            s.tone.local_contrast = 0.0;
            s.tone.contrast = 0.0;
            s.tone.highlights = 0.0;
            s.tone.shadows = 0.0;
            s.tone.saturation = 0.0;
        }
        s.on = Sections::default();
        s
    }
}

/// Modelin toplam adım sayısı. Yüksek tutulur ki başlangıç gürültüsü ince ayarlanabilsin.
pub const TOTAL_STEPS: usize = 20;

/// `regen` (0..1) → gerçekten çalışan adım sayısı (1..7 / 20).
/// Z-Image Turbo'nun kaydırılmış gürültü takviminde bu, 1024² karoda yaklaşık
/// 0.14, 0.26, 0.36, 0.44, 0.51, 0.58, 0.63 başlangıç gürültüsüne karşılık gelir.
pub fn denoise_steps(regen: f32) -> usize {
    (1.0 + regen.clamp(0.0, 1.0) * 6.0).round() as usize
}

/// mlx-gen adım sayısını `int(toplam × güç)` ile bulur; yuvarlama hatasına düşmemek için
/// yarım adım pay bırakılır.
pub fn strength_for(steps: usize) -> f32 {
    (steps as f32 + 0.5) / TOTAL_STEPS as f32
}

const PROMPT_BASE: &str = "Unedited raw photograph, candid, natural photographic rendering with full tonal range and true-to-life color. No retouching, no beauty filter, no HDR tone mapping, no oversharpening.";
// Bilerek dışarıda bırakılanlar: "flyaways" (yüzün üstüne kaynakta olmayan tel çizdiriyor) ve
// "unevenness" (leke ve çil ekletiyor).
const PROMPT_PERSON: &str = " Real human skin with clearly visible pores and fine vellus hair, soft natural skin highlights without plastic shine, fine individual hair strands, natural eyebrows and eyelashes.";
const PROMPT_REST: &str = " Real fabric weave and real-world surface texture.";

pub fn prompt_for(scene: &str, has_person: bool) -> String {
    let mut p = String::new();
    let s = scene.trim();
    if !s.is_empty() {
        p.push_str(s.trim_end_matches('.'));
        p.push_str(". ");
    }
    p.push_str(PROMPT_BASE);
    if has_person {
        p.push_str(PROMPT_PERSON);
    }
    p.push_str(PROMPT_REST);
    p
}

/// Modelin bir kez çalışmasının sonucu. Ton ve kamera ayarları sonradan değişse de geçerlidir.
pub struct Generated {
    pub model_in: Rgb,
    pub model_out: Rgb,
    pub params: ModelParams,
    pub seconds: f32,
    regen: Mutex<Option<std::sync::Arc<Regen>>>,
}

impl Generated {
    pub fn new(model_in: Rgb, model_out: Rgb, params: ModelParams, seconds: f32) -> Self {
        Self { model_in, model_out, params, seconds, regen: Mutex::new(None) }
    }
    /// Bant farkları ve koruma haritaları (bir kez hesaplanır).
    pub fn regen(&self) -> std::sync::Arc<Regen> {
        let mut g = self.regen.lock().unwrap();
        if let Some(r) = g.as_ref() {
            return r.clone();
        }
        let r = std::sync::Arc::new(extract_regen(&self.model_in, &self.model_out));
        *g = Some(r.clone());
        r
    }
}

pub struct Document {
    pub path: PathBuf,
    pub src: Rgb,
    /// Analiz çözünürlüğündeki maskeler (önizleme ve ölçüm için).
    pub masks: Masks,
    /// Görselle aynı çözünürlükteki maskeler.
    pub masks_full: Masks,
    pub stats: Stats,
    pub generated: Option<Generated>,
    /// Ara sonuç önbellekleri: yalnızca kamera ayarı değişince ton ve doku yeniden hesaplanmaz.
    tone_cache: Mutex<Option<(ToneParams, std::sync::Arc<Rgb>)>>,
    tex_cache: Mutex<Option<(ToneParams, TextureParams, std::sync::Arc<Rgb>)>>,
    /// Ton onarımının başvurusu (kaynaktan bir kez).
    tone_ref: Mutex<Option<std::sync::Arc<ToneRef>>>,
    /// Cilt dokusu deseni (ölçek değişince yeniden üretilir).
    skin_cache: Mutex<Option<(f32, std::sync::Arc<SkinField>)>>,
}

/// Cilt dokusu deseninin tohumu: aynı görselde her seferinde aynı desen.
const SKIN_SEED: u32 = 0x5EED_0A11;

/// Modele gönderilecek işin tamamı (belgeden bağımsız, başka iş parçacığına taşınabilir).
pub struct GenRequest {
    pub width: usize,
    pub height: usize,
    pub model_in: Rgb,
    pub jobs: Vec<TileJob>,
    pub steps: usize,
    pub params: ModelParams,
}

/// Bir karonun modele gönderilecek işi.
#[derive(Clone, Debug)]
pub struct TileJob {
    pub tile: Tile,
    pub prompt: String,
}

impl Document {
    pub fn open(path: &Path, seg: &Segmenter) -> Result<Document> {
        let (src, bits) = Rgb::load_with_bits(path)?;
        // 8 bit kaynakta basamaklar kayıpsız biçimde genişletilir (bkz. depth.rs). Sonraki her
        // aşama zaten 32 bit kayan noktada çalışır.
        let expand = bits <= 8 && std::env::var_os("VERITE_NO_EXPAND").is_none();
        let src = if expand { crate::depth::expand(&src, bits) } else { src };
        let mut d = Self::from_image(path, src, seg)?;
        d.stats.source_bits = bits;
        d.stats.depth_expanded = expand;
        Ok(d)
    }

    pub fn from_image(path: &Path, src: Rgb, seg: &Segmenter) -> Result<Document> {
        let masks = seg.segment(&src)?;
        let masks_full = masks.resized(src.w, src.h);
        let stats = measure(&src, &masks);
        Ok(Document {
            path: path.to_path_buf(),
            src,
            masks,
            masks_full,
            stats,
            generated: None,
            tone_cache: Mutex::new(None),
            tex_cache: Mutex::new(None),
            tone_ref: Mutex::new(None),
            skin_cache: Mutex::new(None),
        })
    }

    fn tone_ref(&self) -> std::sync::Arc<ToneRef> {
        let mut g = self.tone_ref.lock().unwrap();
        if let Some(r) = g.as_ref() {
            return r.clone();
        }
        let r = std::sync::Arc::new(tone_ref(&self.src));
        *g = Some(r.clone());
        r
    }

    fn skin_field(&self, scale: f32) -> std::sync::Arc<SkinField> {
        let mut g = self.skin_cache.lock().unwrap();
        if let Some((s, f)) = g.as_ref() {
            if *s == scale {
                return f.clone();
            }
        }
        let f = std::sync::Arc::new(skin_field(&self.src, &self.masks_full, scale, SKIN_SEED));
        *g = Some((scale, f.clone()));
        f
    }

    fn toned(&self, t: &ToneParams) -> std::sync::Arc<Rgb> {
        let mut g = self.tone_cache.lock().unwrap();
        if let Some((p, img)) = g.as_ref() {
            if p == t {
                return img.clone();
            }
        }
        let img = std::sync::Arc::new(apply_tone(&self.src, &self.masks_full, t));
        *g = Some((*t, img.clone()));
        img
    }

    /// Modele verilecek görüntü: ton aşamasından geçmiş kaynak. Model yumuşatılmış ışığı ve
    /// düşük kontrastı görür, dokuyu ona göre üretir.
    pub fn model_input(&self, s: &Settings) -> Rgb {
        (*self.toned(&s.tone)).clone()
    }

    pub fn gen_request(&self, s: &Settings) -> GenRequest {
        GenRequest {
            width: self.src.w,
            height: self.src.h,
            model_in: self.model_input(s),
            jobs: self.tile_jobs(s),
            steps: denoise_steps(s.model.regen),
            params: s.model.clone(),
        }
    }

    /// Önbellekten okunan model çıktısını belgeye bağlar. `tone`: çıktı üretilirken modele
    /// verilen görüntünün ton ayarları (model girdisi bunlarla yeniden kurulur).
    pub fn restore_generated(&mut self, model_out: Rgb, tone: &ToneParams, params: ModelParams, seconds: f32) -> bool {
        if (model_out.w, model_out.h) != (self.src.w, self.src.h) {
            return false;
        }
        let model_in = (*self.toned(tone)).clone();
        self.set_generated(Some(Generated::new(model_in, model_out, params, seconds)));
        true
    }

    /// Yeni model sonucunu belgeye bağlar.
    pub fn set_generated(&mut self, g: Option<Generated>) {
        self.generated = g;
        *self.tex_cache.lock().unwrap() = None;
    }

    /// Karo planı ve karo başına istem.
    pub fn tile_jobs(&self, s: &Settings) -> Vec<TileJob> {
        let (w, h) = (self.src.w, self.src.h);
        let tile = if w.max(h) <= 1344 && w * h <= 1_650_000 { 1344 } else { 1024 };
        let person = self.masks_full.person();
        tiles::plan(w, h, tile, 128)
            .into_iter()
            .map(|t| {
                // Karoda insan (cilt/saç/kıyafet) oranı
                let mut sum = 0f64;
                let mut n = 0f64;
                let step = 4usize;
                let mut y = t.y.max(0) as usize;
                while y < ((t.y + t.h as i64).min(h as i64)) as usize {
                    let mut x = t.x.max(0) as usize;
                    while x < ((t.x + t.w as i64).min(w as i64)) as usize {
                        sum += person.d[y * w + x] as f64;
                        n += 1.0;
                        x += step;
                    }
                    y += step;
                }
                let cover = if n > 0.0 { sum / n } else { 0.0 };
                TileJob { tile: t, prompt: prompt_for(&s.model.scene, cover > 0.02) }
            })
            .collect()
    }

    /// Son görüntü. Model sonucu varsa doku aktarılır.
    pub fn render(&self, s: &Settings) -> Rgb {
        let toned = self.toned(&s.tone);
        let textured: std::sync::Arc<Rgb> = match &self.generated {
            Some(g) if s.texture.skin > 0.0 || s.texture.hair > 0.0 || s.texture.rest > 0.0 => {
                let mut c = self.tex_cache.lock().unwrap();
                match c.as_ref() {
                    Some((t, x, img)) if *t == s.tone && *x == s.texture => img.clone(),
                    _ => {
                        let r = g.regen();
                        let img = std::sync::Arc::new(apply_regen(&toned, &r, &self.masks_full, &s.texture));
                        *c = Some((s.tone, s.texture, img.clone()));
                        img
                    }
                }
            }
            _ => toned,
        };
        let repaired = if s.repair.is_identity() { textured } else { std::sync::Arc::new(apply_repair(&textured, &self.tone_ref(), &s.repair)) };
        let skinned = if s.skin.amount > 0.0 { std::sync::Arc::new(apply_skin(&repaired, &self.skin_field(s.skin.scale), s.skin.amount)) } else { repaired };
        apply_camera(&skinned, &s.camera)
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

fn ramp(x: f32, lo: f32, hi: f32) -> f32 {
    ((x - lo) / (hi - lo)).clamp(0.0, 1.0)
}

/// Ölçümlerden önerilen ayarlar ("Otomatik"). Genel ton ayarları kapalıdır: HDR görünümü
/// ciltte ve saçta modelin yeniden üretimiyle çözülür, kare soldurulmaz.
pub fn auto_settings(st: &Stats) -> Settings {
    let plastic = st.plastic_score;
    let has_face = st.face_count > 0;
    Settings {
        tone: ToneParams {
            // Yalnızca ciltte belirgin parlama ölçüldüyse yerel onarım açılır.
            shine: if st.skin_area > 0.005 { lerp(0.0, 0.55, ramp(st.skin_shine, 0.02, 0.12)) } else { 0.0 },
            ..ToneParams::default()
        },
        texture: TextureParams {
            skin: lerp(0.95, 1.0, plastic),
            hair: 1.0,
            rest: 0.4,
            identity_lock: if has_face { 0.5 } else { 0.6 },
        },
        camera: CameraParams::default(),
        model: ModelParams { regen: 0.5, seed: 7, scene: String::new() },
        skin: SkinParams { amount: auto_skin_amount(st), scale: 0.5 },
        repair: RepairParams { compensate: 1.0, shadows: 0.5, gamma: 0.0, contrast: 0.0 },
        on: Sections::default(),
    }
}

/// Önerilen cilt dokusu: yalnızca gözeneklerin görünebileceği büyüklükte bir yüz varsa, cilt
/// ne kadar plastikse o kadar.
fn auto_skin_amount(st: &Stats) -> f32 {
    if st.face_count == 0 || st.face_px * 0.0034 < 1.6 {
        return 0.0;
    }
    lerp(0.2, 0.4, st.plastic_score)
}

/// Hazır ayarlar.
pub fn preset(name: &str, st: &Stats) -> Settings {
    let mut s = auto_settings(st);
    match name {
        "hafif" | "subtle" => {
            s.texture.skin *= 0.8;
            s.texture.hair = 0.6;
            s.texture.rest = 0.25;
            s.texture.identity_lock = 0.7;
            s.camera.softness = 0.15;
            s.camera.noise = 0.15;
            s.camera.fringe = 0.1;
            s.model.regen = 0.33;
            s.skin.amount *= 0.6;
            s.repair.shadows = 0.35;
        }
        "guclu" | "strong" => {
            s.texture.skin = 1.0;
            s.texture.hair = 1.0;
            s.texture.rest = 0.6;
            s.texture.identity_lock = 0.3;
            s.camera.softness = 0.35;
            s.camera.noise = 0.35;
            s.camera.fringe = 0.25;
            s.model.regen = 0.67;
            if s.skin.amount > 0.0 {
                s.skin.amount = (s.skin.amount * 1.4).min(0.6);
            }
            s.repair.shadows = 0.7;
        }
        _ => {}
    }
    s
}
