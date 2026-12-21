//! Proje dosyası: birlikte düzenlenen fotoğraflar ve her birinin görünümü.
//!
//! Bir proje özgün dosyalara dokunmaz; yalnızca yollarını ve ayarlarını tutar (JSON,
//! `.veriteproject`). Fotoğraf yolu kaybolmuşsa proje dosyasının yanında aynı adla aranır,
//! böylece klasörüyle birlikte taşınan projeler açılmaya devam eder.

use crate::presets::Look;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const EXT: &str = "veriteproject";
/// Extension used while the app was called Ham; still opened.
pub const OLD_EXT: &str = "hamproject";

/// True for a project file, current or old extension.
pub fn is_project_file(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case(EXT) || e.eq_ignore_ascii_case(OLD_EXT))
}
const FORMAT: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PhotoEntry {
    pub path: PathBuf,
    #[serde(default)]
    pub look: Look,
    /// Bu görünümün geldiği ön ayarın adı (bilgi amaçlı).
    #[serde(default)]
    pub preset: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProjectFile {
    #[serde(alias = "ham_project")]
    pub verite_project: u32,
    #[serde(default)]
    pub app_version: String,
    pub photos: Vec<PhotoEntry>,
    /// Son seçili fotoğrafın sırası.
    #[serde(default)]
    pub current: usize,
}

impl ProjectFile {
    pub fn new(photos: Vec<PhotoEntry>, current: usize) -> Self {
        Self { verite_project: FORMAT, app_version: env!("CARGO_PKG_VERSION").into(), photos, current }
    }
}

/// Oturumun kendiliğinden kaydedildiği dosya (adsız proje).
pub fn session_path() -> PathBuf {
    crate::model::paths().data.join(format!("session.{EXT}"))
}

pub fn save(p: &ProjectFile, path: &Path) -> Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(p)?).with_context(|| format!("could not write: {}", tmp.display()))?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Projeyi okur. İkinci değer: bulunamayan fotoğrafların yolları (projeden çıkarılmış).
pub fn load(path: &Path) -> Result<(ProjectFile, Vec<PathBuf>)> {
    let txt = std::fs::read_to_string(path).with_context(|| format!("could not read: {}", path.display()))?;
    let mut p: ProjectFile = serde_json::from_str(&txt).with_context(|| format!("not a Verite project: {}", path.display()))?;
    if p.verite_project > FORMAT {
        bail!("this project was saved by a newer version of Verite");
    }
    let base = path.parent().map(|d| d.to_path_buf()).unwrap_or_default();
    let mut missing = vec![];
    let mut kept = vec![];
    let current_path = p.photos.get(p.current).map(|e| e.path.clone());
    for mut e in p.photos.drain(..) {
        if !e.path.is_file() {
            let beside = e.path.file_name().map(|n| base.join(n));
            match beside {
                Some(b) if b.is_file() => e.path = b,
                _ => {
                    missing.push(e.path);
                    continue;
                }
            }
        }
        kept.push(e);
    }
    p.current = current_path.and_then(|c| kept.iter().position(|e| e.path == c || e.path.file_name() == c.file_name())).unwrap_or(0);
    p.photos = kept;
    Ok((p, missing))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::Settings;

    #[test]
    fn save_load_and_relocate() {
        let tmp = std::env::temp_dir().join(format!("verite-project-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("a")).unwrap();
        std::fs::write(tmp.join("a/one.png"), b"x").unwrap();
        std::fs::write(tmp.join("a/two.png"), b"x").unwrap();
        let mut s = Settings::default();
        s.repair.gamma = 0.2;
        let proj = ProjectFile::new(
            vec![
                PhotoEntry { path: tmp.join("a/one.png"), look: Look::Auto, preset: None },
                PhotoEntry { path: tmp.join("a/two.png"), look: Look::Fixed { settings: s.clone() }, preset: Some("Warm".into()) },
                PhotoEntry { path: tmp.join("a/gone.png"), look: Look::Auto, preset: None },
            ],
            1,
        );
        let file = tmp.join("a/shoot.veriteproject");
        save(&proj, &file).unwrap();
        let (back, missing) = load(&file).unwrap();
        assert_eq!(back.photos.len(), 2);
        assert_eq!(missing, vec![tmp.join("a/gone.png")]);
        assert_eq!(back.current, 1);
        assert_eq!(back.photos[1].look, Look::Fixed { settings: s });

        // Klasör taşınınca fotoğraflar proje dosyasının yanında bulunur.
        std::fs::rename(tmp.join("a"), tmp.join("b")).unwrap();
        let (moved, missing) = load(&tmp.join("b/shoot.veriteproject")).unwrap();
        assert_eq!(moved.photos.len(), 2);
        assert_eq!(missing.len(), 1);
        assert_eq!(moved.photos[0].path, tmp.join("b/one.png"));
        assert_eq!(moved.current, 1);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
