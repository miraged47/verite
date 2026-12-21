//! Kullanıcının kaydettiği ön ayarlar.
//!
//! Bir ön ayar, sağ paneldeki bütün ayarların (yeniden üretim, cilt ışığı, cilde doku, ton
//! onarımı, kamera, genel ton) adlandırılmış bir kopyasıdır. Her görselde aynı değerlerle
//! uygulanır; "Otomatik" gibi görsele göre yeniden hesaplanmaz. Görsele özgü sahne tarifi
//! ön ayara yazılmaz.
//!
//! Dosyalar `<veri klasörü>/presets/*.veritepreset` olarak tutulur (JSON). Aynı dosya ekip içinde
//! paylaşılabilir: dışa aktarılan dosya başka bir Mac'te içe aktarılır ya da pencereye bırakılır.

use crate::pipeline::Settings;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const EXT: &str = "veritepreset";
/// Extension used while the app was called Ham; still read everywhere.
pub const OLD_EXT: &str = "hampreset";

/// True for a preset file, current or old extension.
pub fn is_preset_file(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case(EXT) || e.eq_ignore_ascii_case(OLD_EXT))
}
const FORMAT: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Preset {
    /// Dosya biçiminin sürümü.
    #[serde(alias = "ham_preset")]
    pub verite_preset: u32,
    pub name: String,
    /// Kaydeden uygulamanın sürümü (bilgi amaçlı).
    #[serde(default)]
    pub app_version: String,
    pub settings: Settings,
    /// Görsele uyarlansın mı: açıkken ön ayar, kaydedildiği görselin "Otomatik" ayarlarından
    /// farkı olarak uygulanır (bkz. [`adapt`]).
    #[serde(default)]
    pub adaptive: bool,
    /// Ön ayarın kaydedildiği görselin "Otomatik" ayarları (uyarlama için başvuru).
    #[serde(default)]
    pub base: Option<Settings>,
}

/// Bir görsele uygulanacak görünüm. Görsel açılana kadar çözülmemiş durabilir: ölçümler
/// (ve dolayısıyla "Otomatik" ayarlar) ancak analizden sonra bilinir.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Look {
    /// Görselin kendi ölçümlerine göre önerilen ayarlar.
    #[default]
    Auto,
    /// Her görselde birebir aynı değerler.
    Fixed { settings: Settings },
    /// `settings − base` farkı, görselin kendi "Otomatik" ayarlarının üstüne eklenir.
    Adaptive { settings: Settings, base: Settings },
}

impl Look {
    pub fn resolve(&self, st: &crate::analyze::Stats) -> Settings {
        match self {
            Look::Auto => crate::pipeline::auto_settings(st),
            Look::Fixed { settings } => settings.clone(),
            Look::Adaptive { settings, base } => adapt(&crate::pipeline::auto_settings(st), settings, base),
        }
    }
}

/// `settings`'in `base`'e göre farkını `target_auto`'nun üstüne uygular. Görsele göre
/// değişmeyen ayarlarda sonuç `settings` ile aynıdır; değişenlerde (parlama, cilt dokusu,
/// kimlik kilidi…) görselin kendi ölçümü korunur ve yalnızca kullanıcının yaptığı
/// değişiklik taşınır.
pub fn adapt(target_auto: &Settings, settings: &Settings, base: &Settings) -> Settings {
    let mut o = settings.clone();
    macro_rules! shift {
        ($lo:expr, $hi:expr; $($($f:ident).+),+ $(,)?) => {
            $( o.$($f).+ = (target_auto.$($f).+ + (settings.$($f).+ - base.$($f).+)).clamp($lo, $hi); )+
        };
    }
    shift!(0.0, 1.0;
        tone.local_contrast, tone.contrast, tone.highlights, tone.shadows, tone.saturation,
        tone.face_light, tone.shine, tone.fullness,
        texture.skin, texture.hair, texture.rest, texture.identity_lock,
        camera.softness, camera.noise, camera.fringe, camera.vignette,
        model.regen, skin.amount, skin.scale, repair.compensate, repair.shadows,
    );
    shift!(-1.0, 1.0; repair.gamma, repair.contrast);
    o
}

impl Preset {
    pub fn new(name: &str, settings: &Settings) -> Preset {
        let mut s = settings.clone();
        s.model.scene.clear();
        Preset { verite_preset: FORMAT, name: name.trim().to_string(), app_version: env!("CARGO_PKG_VERSION").into(), settings: s, adaptive: false, base: None }
    }

    /// Kaydedildiği görselin "Otomatik" ayarlarını ekler (uyarlama için).
    pub fn with_base(mut self, base: &Settings, adaptive: bool) -> Preset {
        let mut b = base.clone();
        b.model.scene.clear();
        self.base = Some(b);
        self.adaptive = adaptive;
        self
    }

    /// Bu ön ayarın bir görsele nasıl uygulanacağı.
    pub fn look(&self) -> Look {
        match (&self.base, self.adaptive) {
            (Some(b), true) => Look::Adaptive { settings: self.settings.clone(), base: b.clone() },
            _ => Look::Fixed { settings: self.settings.clone() },
        }
    }

    /// Ölçümleri bilinen bir görsele uygular (uyarlamalıysa görselin "Otomatik"ine göre).
    pub fn apply_to(&self, auto: &Settings, scene: &str) -> Settings {
        let mut s = match (&self.base, self.adaptive) {
            (Some(b), true) => adapt(auto, &self.settings, b),
            _ => self.settings.clone(),
        };
        s.model.scene = scene.to_string();
        s
    }

    /// Ön ayarı bir görsele uygular: bütün değerler ön ayardan, sahne tarifi görselin kendisinden.
    pub fn apply(&self, scene: &str) -> Settings {
        let mut s = self.settings.clone();
        s.model.scene = scene.to_string();
        s
    }

    /// Ekrandaki ayarlar bu ön ayarla aynı mı (sahne tarifi hariç).
    pub fn matches(&self, s: &Settings) -> bool {
        let mut a = s.clone();
        a.model.scene.clear();
        a == self.settings
    }
}

pub fn dir() -> PathBuf {
    crate::model::paths().data.join("presets")
}

/// Dosya adı için güvenli kısa ad (Türkçe harfler korunur, yol ayırıcıları atılır).
fn file_stem(name: &str) -> String {
    let s: String = name
        .trim()
        .chars()
        .map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' || c == '_' { c } else { '_' })
        .collect();
    let s = s.trim().trim_matches('.').to_string();
    if s.is_empty() {
        "preset".into()
    } else {
        s.chars().take(60).collect()
    }
}

pub fn path_for(name: &str) -> PathBuf {
    dir().join(format!("{}.{EXT}", file_stem(name)))
}

pub fn read(path: &Path) -> Result<Preset> {
    let txt = std::fs::read_to_string(path).with_context(|| format!("could not read: {}", path.display()))?;
    let p: Preset = serde_json::from_str(&txt).with_context(|| format!("not a Verite preset: {}", path.display()))?;
    if p.verite_preset > FORMAT {
        bail!("this preset was saved by a newer version of Verite");
    }
    if p.name.trim().is_empty() {
        bail!("the preset has no name");
    }
    Ok(p)
}

fn write_to(p: &Preset, path: &Path) -> Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(p)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Kaydedilmiş bütün ön ayarlar, ada göre sıralı. Okunamayan dosyalar atlanır.
pub fn list() -> Vec<Preset> {
    let mut v: Vec<Preset> = std::fs::read_dir(dir())
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| is_preset_file(p))
                .filter_map(|p| read(&p).ok())
                .collect()
        })
        .unwrap_or_default();
    v.sort_by_key(|p| p.name.to_lowercase());
    v
}

pub fn find(name: &str) -> Option<Preset> {
    list().into_iter().find(|p| p.name == name)
}

pub fn exists(name: &str) -> bool {
    find(name).is_some() || path_for(name).exists()
}

/// Kaydeder; aynı adlı ön ayarın üzerine yazar.
pub fn save(p: &Preset) -> Result<PathBuf> {
    if p.name.trim().is_empty() {
        bail!("give the preset a name");
    }
    let path = match list_paths().into_iter().find(|(_, q)| q.name == p.name) {
        Some((path, _)) => path,
        None => path_for(&p.name),
    };
    write_to(p, &path)?;
    Ok(path)
}

fn list_paths() -> Vec<(PathBuf, Preset)> {
    std::fs::read_dir(dir())
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| is_preset_file(p))
                .filter_map(|p| read(&p).ok().map(|q| (p, q)))
                .collect()
        })
        .unwrap_or_default()
}

pub fn delete(name: &str) -> Result<()> {
    for (path, p) in list_paths() {
        if p.name == name {
            std::fs::remove_file(&path).with_context(|| format!("could not delete: {}", path.display()))?;
        }
    }
    Ok(())
}

pub fn rename(old: &str, new: &str) -> Result<()> {
    let new = new.trim();
    if new.is_empty() {
        bail!("give the preset a name");
    }
    if new != old && exists(new) {
        bail!("a preset named “{new}” already exists");
    }
    let Some(mut p) = find(old) else { bail!("“{old}” was not found") };
    delete(old)?;
    p.name = new.to_string();
    save(&p)?;
    Ok(())
}

/// Başka bir yerden gelen ön ayar dosyasını kitaplığa ekler. Aynı adda farklı bir ön ayar
/// varsa adının sonuna sayı eklenir; birebir aynısı varsa yeniden eklenmez.
pub fn import(path: &Path) -> Result<Preset> {
    let mut p = read(path)?;
    if let Some(existing) = find(&p.name) {
        if existing.settings == p.settings && existing.adaptive == p.adaptive && existing.base == p.base {
            return Ok(existing);
        }
        let base = p.name.clone();
        let mut k = 2;
        while exists(&format!("{base} {k}")) {
            k += 1;
        }
        p.name = format!("{base} {k}");
    }
    save(&p)?;
    Ok(p)
}

pub fn export(p: &Preset, path: &Path) -> Result<()> {
    write_to(p, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_list_import_rename_delete() {
        let tmp = std::env::temp_dir().join(format!("verite-preset-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::env::set_var("VERITE_DATA_DIR", &tmp);

        let mut s = Settings::default();
        s.repair.gamma = 0.3;
        s.skin.amount = 0.4;
        s.model.scene = "a woman outdoors".into();
        let p = Preset::new("Tesseract afiş", &s);
        assert!(p.settings.model.scene.is_empty(), "sahne tarifi ön ayara yazılmamalı");
        save(&p).unwrap();
        assert_eq!(list().len(), 1);

        // Uygulanınca değerler ön ayardan, sahne görselden gelir.
        let applied = find("Tesseract afiş").unwrap().apply("bir adam");
        assert_eq!(applied.repair.gamma, 0.3);
        assert_eq!(applied.model.scene, "bir adam");
        assert!(p.matches(&applied));

        // Dışa aktar → aynı adla içe aktar: birebir aynıysa çoğaltılmaz.
        let out = tmp.join("paylas.veritepreset");
        export(&p, &out).unwrap();
        import(&out).unwrap();
        assert_eq!(list().len(), 1);
        // Aynı ad, farklı değerler: yeni adla eklenir.
        let mut q = p.clone();
        q.settings.repair.gamma = -0.2;
        export(&q, &out).unwrap();
        let got = import(&out).unwrap();
        assert_eq!(got.name, "Tesseract afiş 2");
        assert_eq!(list().len(), 2);

        rename("Tesseract afiş 2", "Soğuk").unwrap();
        assert!(find("Soğuk").is_some() && find("Tesseract afiş 2").is_none());
        assert!(rename("Soğuk", "Tesseract afiş").is_err(), "var olan ada yeniden adlandırılmamalı");
        delete("Soğuk").unwrap();
        assert_eq!(list().len(), 1);

        // Eski sürüm ayar dosyası (cilt/ton onarımı alanları yok) okunabilmeli.
        let old = r#"{"ham_preset":1,"name":"eski","settings":{"tone":{"local_contrast":0,"contrast":0,"highlights":0,"shadows":0,"saturation":0,"face_light":0,"shine":0},"texture":{"skin":1,"hair":1,"rest":0.4,"identity_lock":0.5},"camera":{"softness":0.25,"noise":0.25,"fringe":0.15,"vignette":0,"seed":11},"model":{"regen":0.5,"seed":7,"scene":""}}}"#;
        let oldp = tmp.join("eski.hampreset");
        std::fs::write(&oldp, old).unwrap();
        let e = import(&oldp).unwrap();
        assert_eq!(e.settings.repair, crate::repair::RepairParams::default());

        std::env::remove_var("VERITE_DATA_DIR");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Uyarlama: görsele göre değişmeyen ayarlar aynen taşınır; değişenlerde yalnızca
    /// kullanıcının yaptığı fark taşınır ve sınırlar aşılmaz.
    #[test]
    fn adaptive_look_carries_only_the_users_change() {
        let mut base = Settings::default();
        base.tone.shine = 0.40; // kaynak görselin "Otomatik"i
        base.skin.amount = 0.30;
        let mut edited = base.clone();
        edited.tone.shine = 0.50; // kullanıcı +0,10 yaptı
        edited.repair.gamma = 0.25;
        edited.camera.noise = 0.6;
        let mut target = Settings::default(); // hedef görselin "Otomatik"i
        target.tone.shine = 0.05;
        target.skin.amount = 0.95;
        target.camera.noise = Settings::default().camera.noise;
        let out = adapt(&target, &edited, &base);
        assert!((out.tone.shine - 0.15).abs() < 1e-6, "parlama: {}", out.tone.shine);
        assert!((out.skin.amount - 0.95).abs() < 1e-6);
        assert!((out.repair.gamma - 0.25).abs() < 1e-6);
        assert!((out.camera.noise - 0.6).abs() < 1e-6);
        // Aynı görsele uygulanınca birebir aynı ayarlar çıkar.
        assert_eq!(adapt(&base, &edited, &base), edited);
        // Sınır: 0,95 + 0,2 → 1,0
        let mut e2 = base.clone();
        e2.skin.amount = 0.5;
        assert!((adapt(&target, &e2, &base).skin.amount - 1.0).abs() < 1e-6);
        // Dosya biçimi gidiş-dönüş
        let look = Look::Adaptive { settings: edited.clone(), base: base.clone() };
        let txt = serde_json::to_string(&look).unwrap();
        assert_eq!(serde_json::from_str::<Look>(&txt).unwrap(), look);
        assert_eq!(serde_json::from_str::<Look>(r#"{"kind":"auto"}"#).unwrap(), Look::Auto);
    }
}
