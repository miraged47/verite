//! Model çıktılarının disk önbelleği.
//!
//! Bir görselin cildi ve saçı bir kez yeniden üretildikten sonra sonuç diske yazılır. Görsele
//! geri dönüldüğünde, proje yeniden açıldığında ya da toplu dışa aktarmada model yeniden
//! çalıştırılmaz. Anahtar: kaynak dosya (yol, boyut, değişiklik zamanı) + modelin sonucunu
//! değiştiren ayarlar (adım sayısı, tohum, sahne tarifi, model çeşidi).

use crate::img::Rgb;
use crate::pipeline::{denoise_steps, ModelParams};
use crate::tone::ToneParams;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Önbelleğin tutabileceği en büyük boyut; aşılınca en eski kayıtlar silinir.
pub const MAX_BYTES: u64 = 6 * 1024 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Meta {
    source: String,
    tone: ToneParams,
    params: ModelParams,
    seconds: f32,
}

pub fn dir() -> PathBuf {
    crate::model::paths().data.join("cache").join("textures")
}

fn fnv(bytes: &[u8], mut h: u64) -> u64 {
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
    h
}

/// Bu kaynak + ayarlar için önbellek anahtarı. Dosya okunamıyorsa `None`.
pub fn key(source: &Path, params: &ModelParams, variant: &str) -> Option<String> {
    let md = std::fs::metadata(source).ok()?;
    let mtime = md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
    let canon = std::fs::canonicalize(source).unwrap_or_else(|_| source.to_path_buf());
    let mut h = 0xCBF2_9CE4_8422_2325u64;
    h = fnv(canon.to_string_lossy().as_bytes(), h);
    h = fnv(&md.len().to_le_bytes(), h);
    h = fnv(&mtime.to_le_bytes(), h);
    h = fnv(&(denoise_steps(params.regen) as u64).to_le_bytes(), h);
    h = fnv(&params.seed.to_le_bytes(), h);
    h = fnv(params.scene.trim().as_bytes(), h);
    h = fnv(variant.as_bytes(), h);
    Some(format!("{h:016x}"))
}

fn paths(key: &str) -> (PathBuf, PathBuf) {
    let d = dir();
    (d.join(format!("{key}.png")), d.join(format!("{key}.json")))
}

pub fn exists(key: &str) -> bool {
    let (img, meta) = paths(key);
    img.is_file() && meta.is_file()
}

/// Model çıktısını yazar (16 bit PNG) ve önbelleği boyut sınırına indirir.
pub fn store(key: &str, source: &Path, model_out: &Rgb, tone: &ToneParams, params: &ModelParams, seconds: f32) -> Result<()> {
    let (img, meta) = paths(key);
    std::fs::create_dir_all(dir())?;
    let tmp = img.with_extension("tmp.png");
    model_out.save_png16(&tmp)?;
    std::fs::rename(&tmp, &img)?;
    let m = Meta { source: source.to_string_lossy().to_string(), tone: *tone, params: params.clone(), seconds };
    std::fs::write(&meta, serde_json::to_string(&m)?).with_context(|| format!("could not write: {}", meta.display()))?;
    prune(MAX_BYTES);
    Ok(())
}

/// Önbellekteki çıktı: (model çıktısı, üretim sırasındaki ton ayarları, model ayarları, süre).
pub fn load(key: &str) -> Option<(Rgb, ToneParams, ModelParams, f32)> {
    let (img, meta) = paths(key);
    let m: Meta = serde_json::from_str(&std::fs::read_to_string(&meta).ok()?).ok()?;
    let out = Rgb::load(&img).ok()?;
    // Son kullanım zamanı: budamada en son kullanılanlar kalır.
    let _ = std::fs::File::options().append(true).open(&meta).and_then(|f| f.set_modified(std::time::SystemTime::now()));
    Some((out, m.tone, m.params, m.seconds))
}

pub fn size_bytes() -> u64 {
    std::fs::read_dir(dir()).map(|rd| rd.flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()).unwrap_or(0)
}

pub fn clear() -> Result<()> {
    let d = dir();
    if d.exists() {
        std::fs::remove_dir_all(&d).with_context(|| format!("could not delete: {}", d.display()))?;
    }
    Ok(())
}

/// Toplam boyut `max_bytes`'ı aşıyorsa en uzun süredir kullanılmayan kayıtları siler.
pub fn prune(max_bytes: u64) {
    let Ok(rd) = std::fs::read_dir(dir()) else { return };
    let mut entries: Vec<(std::time::SystemTime, String, u64)> = vec![];
    let mut total = 0u64;
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().is_some_and(|x| x == "json") {
            let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            let (img, meta) = paths(&stem);
            let size = img.metadata().map(|m| m.len()).unwrap_or(0) + meta.metadata().map(|m| m.len()).unwrap_or(0);
            let used = meta.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
            total += size;
            entries.push((used, stem, size));
        }
    }
    entries.sort();
    for (_, stem, size) in entries {
        if total <= max_bytes {
            break;
        }
        let (img, meta) = paths(&stem);
        let _ = std::fs::remove_file(img);
        let _ = std::fs::remove_file(meta);
        total = total.saturating_sub(size);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_load_and_key_sensitivity() {
        let tmp = std::env::temp_dir().join(format!("verite-cache-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::env::set_var("VERITE_DATA_DIR", &tmp);
        let src = tmp.join("a.png");
        let mut im = Rgb::new(8, 6);
        for (i, p) in im.d.iter_mut().enumerate() {
            *p = [i as f32 / 48.0, 0.25, 0.75];
        }
        im.save_png8_plain(&src).unwrap();

        let p = ModelParams { regen: 0.5, seed: 7, scene: String::new() };
        let k = key(&src, &p, "q8").unwrap();
        // Aynı adım sayısına düşen güçler aynı anahtarı verir; tohum, sahne ve çeşit değiştirir.
        assert_eq!(k, key(&src, &ModelParams { regen: 0.52, ..p.clone() }, "q8").unwrap());
        assert_ne!(k, key(&src, &ModelParams { regen: 0.9, ..p.clone() }, "q8").unwrap());
        assert_ne!(k, key(&src, &ModelParams { seed: 8, ..p.clone() }, "q8").unwrap());
        assert_ne!(k, key(&src, &ModelParams { scene: "a man".into(), ..p.clone() }, "q8").unwrap());
        assert_ne!(k, key(&src, &p, "q4").unwrap());

        assert!(!exists(&k));
        let tone = ToneParams { shine: 0.3, ..Default::default() };
        store(&k, &src, &im, &tone, &p, 12.5).unwrap();
        assert!(exists(&k));
        let (out, t2, p2, secs) = load(&k).unwrap();
        assert_eq!((out.w, out.h), (8, 6));
        assert!((out.d[10][0] - im.d[10][0]).abs() < 1e-4, "16 bit gidiş-dönüş");
        assert_eq!(t2, tone);
        assert_eq!(p2, p);
        assert_eq!(secs, 12.5);
        assert!(size_bytes() > 0);
        prune(0);
        assert!(!exists(&k));
        std::env::remove_var("VERITE_DATA_DIR");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
