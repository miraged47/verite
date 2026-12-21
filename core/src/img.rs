//! Görüntü kapları, dosya okuma/yazma ve renk dönüşümleri.
//!
//! Bütün işlem 32 bit kayan noktada yapılır. `Rgb` değerleri aksi belirtilmedikçe
//! sRGB eğrisiyle kodlanmış (ekrana giden) 0..1 aralığındadır.

use anyhow::{anyhow, Context, Result};
use rayon::prelude::*;
use std::path::Path;

/// Tek kanallı görüntü (maske, parlaklık vb.).
#[derive(Clone, Debug)]
pub struct Plane {
    pub w: usize,
    pub h: usize,
    pub d: Vec<f32>,
}

impl Plane {
    pub fn new(w: usize, h: usize, v: f32) -> Self {
        Self { w, h, d: vec![v; w * h] }
    }
    #[inline]
    pub fn at(&self, x: usize, y: usize) -> f32 {
        self.d[y * self.w + x]
    }
    /// Kenarlarda en yakın pikseli kullanan iki doğrusal örnekleme (x, y piksel merkezli).
    #[inline]
    pub fn sample(&self, x: f32, y: f32) -> f32 {
        let x = x.clamp(0.0, (self.w - 1) as f32);
        let y = y.clamp(0.0, (self.h - 1) as f32);
        let x0 = x.floor() as usize;
        let y0 = y.floor() as usize;
        let x1 = (x0 + 1).min(self.w - 1);
        let y1 = (y0 + 1).min(self.h - 1);
        let fx = x - x0 as f32;
        let fy = y - y0 as f32;
        let a = self.d[y0 * self.w + x0] * (1.0 - fx) + self.d[y0 * self.w + x1] * fx;
        let b = self.d[y1 * self.w + x0] * (1.0 - fx) + self.d[y1 * self.w + x1] * fx;
        a * (1.0 - fy) + b * fy
    }
    pub fn map(&self, f: impl Fn(f32) -> f32 + Sync) -> Plane {
        Plane { w: self.w, h: self.h, d: self.d.par_iter().map(|&v| f(v)).collect() }
    }
    pub fn zip(&self, o: &Plane, f: impl Fn(f32, f32) -> f32 + Sync) -> Plane {
        assert_eq!((self.w, self.h), (o.w, o.h));
        Plane {
            w: self.w,
            h: self.h,
            d: self.d.par_iter().zip(o.d.par_iter()).map(|(&a, &b)| f(a, b)).collect(),
        }
    }
    pub fn mean(&self) -> f32 {
        if self.d.is_empty() {
            return 0.0;
        }
        (self.d.par_iter().map(|&v| v as f64).sum::<f64>() / self.d.len() as f64) as f32
    }
    /// Yeniden boyutlandırma: küçültürken alan ortalaması, büyütürken iki doğrusal.
    pub fn resize(&self, nw: usize, nh: usize) -> Plane {
        if nw == self.w && nh == self.h {
            return self.clone();
        }
        let sx = self.w as f32 / nw as f32;
        let sy = self.h as f32 / nh as f32;
        let mut out = Plane::new(nw, nh, 0.0);
        if sx <= 1.0 && sy <= 1.0 {
            out.d.par_chunks_mut(nw).enumerate().for_each(|(y, row)| {
                let fy = (y as f32 + 0.5) * sy - 0.5;
                for (x, o) in row.iter_mut().enumerate() {
                    let fx = (x as f32 + 0.5) * sx - 0.5;
                    *o = self.sample(fx, fy);
                }
            });
        } else {
            // Alan ortalaması (kutunun kapsadığı pikseller, kesirli kenarlar ağırlıklı).
            let tmp_w = nw;
            let mut tmp = vec![0f32; tmp_w * self.h];
            tmp.par_chunks_mut(tmp_w).enumerate().for_each(|(y, row)| {
                let src = &self.d[y * self.w..(y + 1) * self.w];
                resample_line(src, row, sx);
            });
            // Dikey
            let cols: Vec<Vec<f32>> = (0..nw)
                .into_par_iter()
                .map(|x| {
                    let col: Vec<f32> = (0..self.h).map(|y| tmp[y * tmp_w + x]).collect();
                    let mut o = vec![0f32; nh];
                    resample_line(&col, &mut o, sy);
                    o
                })
                .collect();
            for (x, col) in cols.iter().enumerate() {
                for y in 0..nh {
                    out.d[y * nw + x] = col[y];
                }
            }
        }
        out
    }
}

/// Bir satırı `scale` (kaynak/hedef) oranıyla yeniden örnekler. scale>1: alan ortalaması.
fn resample_line(src: &[f32], dst: &mut [f32], scale: f32) {
    let n = src.len();
    if scale <= 1.0 {
        for (x, o) in dst.iter_mut().enumerate() {
            let fx = ((x as f32 + 0.5) * scale - 0.5).clamp(0.0, (n - 1) as f32);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(n - 1);
            let t = fx - x0 as f32;
            *o = src[x0] * (1.0 - t) + src[x1] * t;
        }
        return;
    }
    for (x, o) in dst.iter_mut().enumerate() {
        let a = x as f32 * scale;
        let b = ((x + 1) as f32 * scale).min(n as f32);
        let i0 = a.floor() as usize;
        let i1 = (b.ceil() as usize).min(n);
        let mut acc = 0f32;
        let mut wsum = 0f32;
        for (i, &v) in src.iter().enumerate().take(i1).skip(i0) {
            let lo = (i as f32).max(a);
            let hi = ((i + 1) as f32).min(b);
            let w = (hi - lo).max(0.0);
            acc += v * w;
            wsum += w;
        }
        *o = if wsum > 0.0 { acc / wsum } else { src[i0.min(n - 1)] };
    }
}

/// Üç kanallı görüntü.
#[derive(Clone, Debug)]
pub struct Rgb {
    pub w: usize,
    pub h: usize,
    pub d: Vec<[f32; 3]>,
}

pub const LUMA: [f32; 3] = [0.2126, 0.7152, 0.0722];

#[inline]
pub fn luma_of(p: &[f32; 3]) -> f32 {
    LUMA[0] * p[0] + LUMA[1] * p[1] + LUMA[2] * p[2]
}

const LUT_N: usize = 4096;

fn eotf_exact(v: f32) -> f32 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn oetf_exact(l: f32) -> f32 {
    if l <= 0.003_130_8 {
        12.92 * l
    } else {
        1.055 * l.powf(1.0 / 2.4) - 0.055
    }
}

fn eotf_lut() -> &'static [f32] {
    static L: std::sync::OnceLock<Vec<f32>> = std::sync::OnceLock::new();
    L.get_or_init(|| (0..=LUT_N + 1).map(|i| eotf_exact((i as f32 / LUT_N as f32).min(1.0))).collect())
}

/// Karekök ekseninde tablo: eğri bu eksende neredeyse doğrusaldır, sıfıra yakın da hassastır.
fn oetf_lut() -> &'static [f32] {
    static L: std::sync::OnceLock<Vec<f32>> = std::sync::OnceLock::new();
    L.get_or_init(|| {
        (0..=LUT_N + 1)
            .map(|i| {
                let s = (i as f32 / LUT_N as f32).min(1.0);
                oetf_exact(s * s)
            })
            .collect()
    })
}

/// sRGB kodlu değer → doğrusal ışık (tablolu, 0..1 aralığına kırpılır).
#[inline]
pub fn eotf(v: f32) -> f32 {
    let t = eotf_lut();
    let x = v.clamp(0.0, 1.0) * LUT_N as f32;
    let i = x as usize;
    let f = x - i as f32;
    t[i] + (t[i + 1] - t[i]) * f
}

/// Doğrusal ışık → sRGB kodlu değer (tablolu, 0..1 aralığına kırpılır).
#[inline]
pub fn oetf(l: f32) -> f32 {
    let t = oetf_lut();
    let x = l.clamp(0.0, 1.0).sqrt() * LUT_N as f32;
    let i = x as usize;
    let f = x - i as f32;
    t[i] + (t[i + 1] - t[i]) * f
}

#[cfg(test)]
mod transfer_tests {
    use super::*;
    #[test]
    fn luts_match_exact_curves() {
        let mut worst = 0f32;
        for i in 0..=200_000 {
            let v = i as f32 / 200_000.0;
            worst = worst.max((eotf(v) - eotf_exact(v)).abs());
            worst = worst.max((oetf(v) - oetf_exact(v)).abs());
            // gidiş-dönüş
            worst = worst.max((oetf(eotf(v)) - v).abs());
        }
        assert!(worst < 2e-5, "en büyük hata {worst}");
    }
}

impl Rgb {
    pub fn new(w: usize, h: usize) -> Self {
        Self { w, h, d: vec![[0.0; 3]; w * h] }
    }

    pub fn channel(&self, c: usize) -> Plane {
        Plane { w: self.w, h: self.h, d: self.d.par_iter().map(|p| p[c]).collect() }
    }

    pub fn from_planes(r: &Plane, g: &Plane, b: &Plane) -> Rgb {
        Rgb {
            w: r.w,
            h: r.h,
            d: (0..r.d.len()).into_par_iter().map(|i| [r.d[i], g.d[i], b.d[i]]).collect(),
        }
    }

    /// Kodlu değerler üzerinden parlaklık (luma).
    pub fn luma(&self) -> Plane {
        Plane { w: self.w, h: self.h, d: self.d.par_iter().map(luma_of).collect() }
    }

    pub fn to_linear(&self) -> Rgb {
        Rgb {
            w: self.w,
            h: self.h,
            d: self.d.par_iter().map(|p| [eotf(p[0]), eotf(p[1]), eotf(p[2])]).collect(),
        }
    }

    pub fn to_encoded(&self) -> Rgb {
        Rgb {
            w: self.w,
            h: self.h,
            d: self
                .d
                .par_iter()
                .map(|p| [oetf(p[0].max(0.0)), oetf(p[1].max(0.0)), oetf(p[2].max(0.0))])
                .collect(),
        }
    }

    pub fn resize(&self, nw: usize, nh: usize) -> Rgb {
        if nw == self.w && nh == self.h {
            return self.clone();
        }
        let r = self.channel(0).resize(nw, nh);
        let g = self.channel(1).resize(nw, nh);
        let b = self.channel(2).resize(nw, nh);
        Rgb::from_planes(&r, &g, &b)
    }

    /// Uzun kenarı en çok `max_side` olacak şekilde küçültür (büyütmez).
    pub fn fit(&self, max_side: usize) -> Rgb {
        let long = self.w.max(self.h);
        if long <= max_side {
            return self.clone();
        }
        let s = max_side as f32 / long as f32;
        self.resize(((self.w as f32 * s).round() as usize).max(1), ((self.h as f32 * s).round() as usize).max(1))
    }

    pub fn crop(&self, x: usize, y: usize, w: usize, h: usize) -> Rgb {
        let mut out = Rgb::new(w, h);
        for yy in 0..h {
            let s = (y + yy) * self.w + x;
            out.d[yy * w..(yy + 1) * w].copy_from_slice(&self.d[s..s + w]);
        }
        out
    }

    /// Yansıtarak doldurulmuş kırpım: görüntünün dışına taşan bölgeler aynalanır.
    pub fn crop_reflect(&self, x: i64, y: i64, w: usize, h: usize) -> Rgb {
        let mut out = Rgb::new(w, h);
        let rx: Vec<usize> = (0..w).map(|i| reflect(x + i as i64, self.w)).collect();
        out.d.par_chunks_mut(w).enumerate().for_each(|(yy, row)| {
            let sy = reflect(y + yy as i64, self.h);
            for (i, o) in row.iter_mut().enumerate() {
                *o = self.d[sy * self.w + rx[i]];
            }
        });
        out
    }

    /// Küçük önizleme (RGBA8): `(genişlik, yükseklik, baytlar)`. Film şeridi için.
    pub fn load_thumbnail(path: &Path, max_side: u32) -> Result<(usize, usize, Vec<u8>)> {
        let reader = image::ImageReader::open(path)
            .with_context(|| format!("could not open the file: {}", path.display()))?
            .with_guessed_format()?;
        let mut decoder = reader.into_decoder().with_context(|| format!("could not decode the image: {}", path.display()))?;
        let orientation = image::ImageDecoder::orientation(&mut decoder).unwrap_or(image::metadata::Orientation::NoTransforms);
        let mut im = image::DynamicImage::from_decoder(decoder).with_context(|| format!("could not decode the image: {}", path.display()))?;
        im.apply_orientation(orientation);
        let t = im.thumbnail(max_side, max_side).to_rgba8();
        Ok((t.width() as usize, t.height() as usize, t.into_raw()))
    }

    pub fn load(path: &Path) -> Result<Rgb> {
        Ok(Self::load_with_bits(path)?.0)
    }

    /// Görseli ve kaynağın kanal başına bit derinliğini (8, 16, 32) okur.
    pub fn load_with_bits(path: &Path) -> Result<(Rgb, u32)> {
        let reader = image::ImageReader::open(path)
            .with_context(|| format!("could not open the file: {}", path.display()))?
            .with_guessed_format()?;
        let mut decoder = reader.into_decoder().with_context(|| format!("could not decode the image: {}", path.display()))?;
        // Telefon fotoğraflarındaki döndürme bilgisi uygulanır.
        let orientation = image::ImageDecoder::orientation(&mut decoder).unwrap_or(image::metadata::Orientation::NoTransforms);
        let mut im = image::DynamicImage::from_decoder(decoder).with_context(|| format!("could not decode the image: {}", path.display()))?;
        im.apply_orientation(orientation);
        let (w, h) = (im.width() as usize, im.height() as usize);
        if w == 0 || h == 0 {
            return Err(anyhow!("the image is empty"));
        }
        let has_alpha = im.color().has_alpha();
        let bits = (im.color().bits_per_pixel() as u32 / im.color().channel_count().max(1) as u32).max(1);
        let d: Vec<[f32; 3]> = if has_alpha {
            // Saydam görseller siyah yerine nötr gri zemine oturtulur.
            let buf = im.to_rgba16();
            buf.as_raw()
                .par_chunks_exact(4)
                .map(|p| {
                    let a = p[3] as f32 / 65535.0;
                    let f = |v: u16| (v as f32 / 65535.0) * a + 0.5 * (1.0 - a);
                    [f(p[0]), f(p[1]), f(p[2])]
                })
                .collect()
        } else {
            let buf = im.to_rgb16();
            buf.as_raw()
                .par_chunks_exact(3)
                .map(|p| [p[0] as f32 / 65535.0, p[1] as f32 / 65535.0, p[2] as f32 / 65535.0])
                .collect()
        };
        Ok((Rgb { w, h, d }, bits))
    }

    /// 8 bit RGB baytları (gürültü biçimli yuvarlama ile, bantlanmayı önler).
    pub fn to_rgb8(&self, dither: bool) -> Vec<u8> {
        let mut out = vec![0u8; self.w * self.h * 3];
        out.par_chunks_mut(self.w * 3).enumerate().for_each(|(y, row)| {
            let mut s = (y as u32).wrapping_mul(0x9E37_79B9) ^ 0x85EB_CA6B;
            for x in 0..self.w {
                let p = &self.d[y * self.w + x];
                for c in 0..3 {
                    let n = if dither {
                        s ^= s << 13;
                        s ^= s >> 17;
                        s ^= s << 5;
                        (s as f32 / u32::MAX as f32) - 0.5
                    } else {
                        0.0
                    };
                    row[x * 3 + c] = (p[c].clamp(0.0, 1.0) * 255.0 + 0.5 + n).clamp(0.0, 255.0) as u8;
                }
            }
        });
        out
    }

    pub fn to_rgba8(&self) -> Vec<u8> {
        let mut out = vec![255u8; self.w * self.h * 4];
        out.par_chunks_mut(4).zip(self.d.par_iter()).for_each(|(o, p)| {
            o[0] = (p[0].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            o[1] = (p[1].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            o[2] = (p[2].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        });
        out
    }

    pub fn from_rgb8(w: usize, h: usize, bytes: &[u8]) -> Rgb {
        Rgb {
            w,
            h,
            d: bytes
                .par_chunks_exact(3)
                .map(|p| [p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0])
                .collect(),
        }
    }

    pub fn save_png8(&self, path: &Path) -> Result<()> {
        let bytes = self.to_rgb8(true);
        image::save_buffer(path, &bytes, self.w as u32, self.h as u32, image::ExtendedColorType::Rgb8)
            .with_context(|| format!("could not write: {}", path.display()))?;
        Ok(())
    }

    /// Yuvarlama gürültüsü eklemeden 8 bit PNG (modele giden karolar için).
    pub fn save_png8_plain(&self, path: &Path) -> Result<()> {
        let bytes = self.to_rgb8(false);
        image::save_buffer(path, &bytes, self.w as u32, self.h as u32, image::ExtendedColorType::Rgb8)
            .with_context(|| format!("could not write: {}", path.display()))?;
        Ok(())
    }

    pub fn save_png16(&self, path: &Path) -> Result<()> {
        let mut raw = vec![0u8; self.w * self.h * 6];
        raw.par_chunks_mut(6).zip(self.d.par_iter()).for_each(|(o, p)| {
            for c in 0..3 {
                let v = (p[c].clamp(0.0, 1.0) * 65535.0 + 0.5) as u16;
                o[c * 2..c * 2 + 2].copy_from_slice(&v.to_ne_bytes());
            }
        });
        image::save_buffer(path, &raw, self.w as u32, self.h as u32, image::ExtendedColorType::Rgb16)
            .with_context(|| format!("could not write: {}", path.display()))?;
        Ok(())
    }

    pub fn save_jpeg(&self, path: &Path, quality: u8) -> Result<()> {
        let bytes = self.to_rgb8(true);
        let f = std::fs::File::create(path).with_context(|| format!("could not write: {}", path.display()))?;
        let mut w = std::io::BufWriter::new(f);
        let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut w, quality.clamp(1, 100));
        image::ImageEncoder::write_image(enc, &bytes, self.w as u32, self.h as u32, image::ExtendedColorType::Rgb8)?;
        Ok(())
    }
}

/// Aynalamalı kenar indeksi.
#[inline]
pub fn reflect(i: i64, n: usize) -> usize {
    let n = n as i64;
    if n == 1 {
        return 0;
    }
    let period = 2 * (n - 1);
    let mut m = i % period;
    if m < 0 {
        m += period;
    }
    if m >= n {
        m = period - m;
    }
    m as usize
}

/// Sıralı örneklemden yüzdelik (0..1). `stride` ile seyrek örnekleme yapılır.
pub fn percentiles(values: impl Iterator<Item = f32>, qs: &[f32]) -> Vec<f32> {
    let mut v: Vec<f32> = values.filter(|x| x.is_finite()).collect();
    if v.is_empty() {
        return vec![0.0; qs.len()];
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    qs.iter()
        .map(|q| {
            let i = ((v.len() - 1) as f32 * q.clamp(0.0, 1.0)).round() as usize;
            v[i]
        })
        .collect()
}
