//! Ton aşaması: ciltte yerel ışık onarımı (parlama, dolgunluk, yüz ışığı) ve isteğe bağlı
//! genel ton ayarları.
//!
//! Varsayılan olarak genel ton ayarlarının hepsi kapalıdır: kare soldurulmaz, siyah ve beyaz
//! noktası kaynaktaki yerinde kalır. Ciltteki HDR görünümünü model yeniden üreterek çözer
//! (bkz. `texture`); buradaki onarımlar yalnızca cilt maskesinin içinde çalışır.
//! Kazanç doğrusal ışıkta uygulanır, böylece renk tonu kaymaz.

use crate::filters::{gauss_blur, guided, masked_blur, smoothstep};
use crate::img::{eotf, oetf, Plane, Rgb, LUMA};
use crate::seg::Masks;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToneParams {
    /// Orta ölçekli yerel kontrastı (HDR "clarity") azaltma, 0..1.
    pub local_contrast: f32,
    /// Genel kontrastı düşürme, 0..1.
    pub contrast: f32,
    /// Parlak uçları yumuşatma, 0..1.
    pub highlights: f32,
    /// Gölgeleri açma (siyah noktayı kaldırma), 0..1.
    pub shadows: f32,
    /// Doygunluğu azaltma, 0..1.
    pub saturation: f32,
    /// Yüzdeki aydınlık/gölge oranını yumuşatma, 0..1.
    pub face_light: f32,
    /// Ciltteki parlamayı (yağlı/plastik parlaklık) azaltma, 0..1.
    pub shine: f32,
    /// Dolgunluk, 0..1: cilt ve saçta orta tonları koyulaştırır, rengi doyurur. Soldurmanın
    /// tersidir; siyaha ve cildin kendi parlak ucuna dokunmaz.
    #[serde(default)]
    pub fullness: f32,
}

impl Default for ToneParams {
    /// Varsayılan: hiçbir ton müdahalesi yok.
    fn default() -> Self {
        Self { local_contrast: 0.0, contrast: 0.0, highlights: 0.0, shadows: 0.0, saturation: 0.0, face_light: 0.0, shine: 0.0, fullness: 0.0 }
    }
}

impl ToneParams {
    pub fn is_identity(&self) -> bool {
        self.local_contrast <= 0.0
            && self.contrast <= 0.0
            && self.highlights <= 0.0
            && self.shadows <= 0.0
            && self.saturation <= 0.0
            && self.face_light <= 0.0
            && self.shine <= 0.0
            && self.fullness <= 0.0
    }
    /// Genel (bütün kareyi etkileyen) ton ayarlarından biri açık mı?
    pub fn has_global(&self) -> bool {
        self.local_contrast > 0.0 || self.contrast > 0.0 || self.highlights > 0.0 || self.shadows > 0.0 || self.saturation > 0.0
    }
}

/// Parlaklığın (sRGB kodlu, 0..1) katmanları.
pub struct Layers {
    /// Algısal parlaklık: doğrusal parlaklığın sRGB kodlu hâli.
    pub l: Plane,
    /// Geniş ölçekli aydınlatma (kenar korumalı).
    pub base: Plane,
    /// Orta ölçek tabanı; `mid - base` clarity bandıdır, `l - mid` ince ayrıntıdır.
    pub mid: Plane,
}

/// Doğrusal görüntüden algısal parlaklık düzlemi.
pub fn lightness(lin: &Rgb) -> Plane {
    Plane {
        w: lin.w,
        h: lin.h,
        d: lin.d.par_iter().map(|p| oetf((LUMA[0] * p[0] + LUMA[1] * p[1] + LUMA[2] * p[2]).max(0.0))).collect(),
    }
}

pub fn decompose(l: &Plane) -> Layers {
    let long = l.w.max(l.h);
    let r_big = ((long as f32 * 0.022).round() as usize).max(4);
    let r_small = ((long as f32 * 0.0035).round() as usize).max(2);
    let (base, mid) = rayon::join(|| guided(l, l, r_big, 0.012), || guided(l, l, r_small, 0.0035));
    Layers { l: l.clone(), base, mid }
}

/// Geniş aydınlatma katmanına uygulanan ton eğrisi.
#[inline]
pub fn base_curve(b: f32, p: &ToneParams) -> f32 {
    let pivot = 0.46f32;
    // Genel kontrast: orta griye doğru sıkıştır.
    let mut x = pivot + (b - pivot) * (1.0 - 0.30 * p.contrast);
    // Parlak uç omzu.
    let t = 0.60f32;
    if x > t && p.highlights > 0.0 {
        let a = 0.95 * p.highlights;
        let u = (x - t) / (1.0 - t);
        x = t + (1.0 - t) * u / (1.0 + a * u);
    }
    // Gölge tabanı: siyah noktayı kaldır (telefon sensöründe gerçek sıfır siyah olmaz).
    if p.shadows > 0.0 {
        let k = (1.0 - x).clamp(0.0, 1.0);
        x += 0.065 * p.shadows * k * k * k;
        // Koyu bölgeleri biraz aç.
        let d = (0.35 - x).max(0.0) / 0.35;
        x += 0.05 * p.shadows * d * (1.0 - d) * 4.0 * 0.5;
    }
    x.clamp(0.0, 1.0)
}

/// Yüz ve cilt için parlaklık düzeltme haritası (kodlu parlaklık biriminde, toplanır).
///
/// Her yüz için: cildin geniş ölçekli aydınlatması bulunur, yüz ortalamasına doğru çekilir
/// (aydınlık taraf iner, gölge taraf açılır: dolgu ışığı etkisi) ve orta ölçekli parlak
/// lekeler (alın, burun, elmacık parlaması) bastırılır. Harita pürüzsüzdür; gözenek, kıl ve
/// çizgilere dokunmaz.
pub fn face_light_map(l: &Plane, masks: &Masks, face_light: f32, shine: f32) -> Plane {
    let (w, h) = (l.w, l.h);
    let mut delta = Plane::new(w, h, 0.0);
    if (face_light <= 0.0 && shine <= 0.0) || w == 0 || h == 0 {
        return delta;
    }
    debug_assert_eq!((masks.w, masks.h), (w, h));

    for f in &masks.faces {
        let bx0 = f.x0 * w as f32;
        let by0 = f.y0 * h as f32;
        let bx1 = f.x1 * w as f32;
        let by1 = f.y1 * h as f32;
        let fs = (bx1 - bx0).max(by1 - by0).max(8.0);
        let pad = fs * 0.55;
        let x0 = (bx0 - pad).floor().max(0.0) as usize;
        let y0 = (by0 - pad).floor().max(0.0) as usize;
        let x1 = ((bx1 + pad).ceil() as usize).min(w);
        let y1 = ((by1 + pad * 1.3).ceil() as usize).min(h);
        if x1 <= x0 + 4 || y1 <= y0 + 4 {
            continue;
        }
        let (rw, rh) = (x1 - x0, y1 - y0);
        // Hız: yüz yaklaşık 220 piksel olacak şekilde küçültülmüş bölgede çalış.
        let scale = (220.0 / fs).min(1.0);
        let (sw, sh) = (((rw as f32 * scale).round() as usize).max(8), ((rh as f32 * scale).round() as usize).max(8));
        let crop = |p: &Plane| -> Plane {
            let mut c = Plane::new(rw, rh, 0.0);
            for yy in 0..rh {
                c.d[yy * rw..(yy + 1) * rw].copy_from_slice(&p.d[(y0 + yy) * w + x0..(y0 + yy) * w + x1]);
            }
            c.resize(sw, sh)
        };
        let x = crop(l);
        let mf = crop(&masks.face);
        let mb = crop(&masks.body);
        let m = mf.zip(&mb, |a, b| (a + 0.7 * b).min(1.0));
        let fss = fs * scale;
        let wsum: f32 = m.d.iter().sum();
        if wsum < 16.0 {
            continue;
        }
        let large = masked_blur(&x, &m, fss * 0.16);
        let medium = masked_blur(&x, &m, fss * 0.04);
        // Yüz ortalaması (yalnızca yüz cildi üzerinden).
        let fsum: f32 = mf.d.iter().sum();
        let mu = if fsum > 8.0 {
            large.d.iter().zip(&mf.d).map(|(a, b)| a * b).sum::<f32>() / fsum
        } else {
            large.d.iter().zip(&m.d).map(|(a, b)| a * b).sum::<f32>() / wsum
        };
        let soft = gauss_blur(&m, (fss * 0.025).max(1.0));
        let mut dl = Plane::new(sw, sh, 0.0);
        for i in 0..dl.d.len() {
            let mut d = 0.0f32;
            // Aydınlatma oranını yumuşat. Gölge tarafını açmak, aydınlık tarafı indirmekten
            // biraz daha güçlü: yüz kararmasın.
            let dev = mu - large.d[i];
            let k = if dev > 0.0 { 0.62 } else { 0.50 };
            d += (dev * k * face_light).clamp(-0.22, 0.22);
            // Parlama: orta ölçekli parlak leke.
            let hot = (medium.d[i] - large.d[i] - 0.015).max(0.0);
            let bright = smoothstep(0.45, 0.8, x.d[i]);
            d -= hot * 0.85 * shine * (0.35 + 0.65 * bright);
            // Çok parlak cilt pikselleri (patlamaya yakın) biraz daha indirilir.
            d -= (x.d[i] - 0.86).max(0.0) * 0.5 * shine;
            dl.d[i] = d * soft.d[i].min(m.d[i].max(soft.d[i] * 0.6));
        }
        let dl = gauss_blur(&dl, (fss * 0.012).max(0.6));
        // Tam çözünürlüğe geri yay.
        let fx = sw as f32 / rw as f32;
        let fy = sh as f32 / rh as f32;
        let rows: Vec<Vec<f32>> = (0..rh)
            .into_par_iter()
            .map(|yy| {
                let sy = (yy as f32 + 0.5) * fy - 0.5;
                (0..rw).map(|xx| dl.sample((xx as f32 + 0.5) * fx - 0.5, sy)).collect()
            })
            .collect();
        for (yy, row) in rows.iter().enumerate() {
            let o = &mut delta.d[(y0 + yy) * w + x0..(y0 + yy) * w + x1];
            for (ov, v) in o.iter_mut().zip(row) {
                // Üst üste binen yüz bölgelerinde en güçlü düzeltme geçerli olur.
                if v.abs() > ov.abs() {
                    *ov = *v;
                }
            }
        }
    }

    // Yüz dışındaki cilt (omuz, kol, göğüs): yalnızca parlama bastırılır.
    if shine > 0.0 {
        let long = w.max(h);
        let s = (640.0 / long as f32).min(1.0);
        let (sw, sh) = (((w as f32 * s).round() as usize).max(8), ((h as f32 * s).round() as usize).max(8));
        let x = l.resize(sw, sh);
        let m = masks.body.resize(sw, sh);
        if m.d.iter().sum::<f32>() > 32.0 {
            let ls = sw.max(sh) as f32;
            let large = masked_blur(&x, &m, ls * 0.035);
            let medium = masked_blur(&x, &m, ls * 0.009);
            let soft = gauss_blur(&m, 1.5);
            let mut dl = Plane::new(sw, sh, 0.0);
            for i in 0..dl.d.len() {
                let hot = (medium.d[i] - large.d[i] - 0.02).max(0.0);
                let bright = smoothstep(0.45, 0.8, x.d[i]);
                dl.d[i] = -(hot * 0.8 * shine * (0.3 + 0.7 * bright) + (x.d[i] - 0.86).max(0.0) * 0.45 * shine) * soft.d[i].min(m.d[i]);
            }
            let dl = gauss_blur(&dl, 0.8);
            let fx = sw as f32 / w as f32;
            let fy = sh as f32 / h as f32;
            delta.d.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
                let sy = (y as f32 + 0.5) * fy - 0.5;
                for (xx, o) in row.iter_mut().enumerate() {
                    let v = dl.sample((xx as f32 + 0.5) * fx - 0.5, sy);
                    if o.abs() < 1e-6 {
                        *o = v;
                    }
                }
            });
        }
    }
    delta
}

/// Ton aşaması: HDR kırma + yüz ışığı. Girdi ve çıktı sRGB kodludur.
/// `masks` görselle aynı çözünürlükte olmalıdır.
pub fn apply_tone(src: &Rgb, masks: &Masks, p: &ToneParams) -> Rgb {
    if p.is_identity() {
        return src.clone();
    }
    let lin = src.to_linear();
    let l = lightness(&lin);
    let n = l.d.len();

    // 1) Genel ton + yerel kontrast (yalnızca açıksa; varsayılan kapalı).
    let mut l1 = if p.has_global() {
        let layers = decompose(&l);
        let mid_gain = 1.0 - 0.62 * p.local_contrast;
        let mut l1 = Plane::new(l.w, l.h, 0.0);
        l1.d.par_iter_mut().enumerate().for_each(|(i, o)| {
            let b = layers.base.d[i];
            let m = layers.mid.d[i] - b;
            let f = layers.l.d[i] - layers.mid.d[i];
            *o = (base_curve(b, p) + mid_gain * m + f).clamp(0.0, 1.0);
        });
        l1
    } else {
        l.clone()
    };

    // 2) Yüz ışığı.
    if p.face_light > 0.0 || p.shine > 0.0 {
        let delta = face_light_map(&l1, masks, p.face_light, p.shine);
        l1.d.par_iter_mut().zip(delta.d.par_iter()).for_each(|(o, d)| *o = (*o + *d).clamp(0.0, 1.0));
    }

    // 3) Dolgunluk: cilt ve saçta orta tonlar koyulaşır, renk doyar. Eğri, cildin kendi parlak
    //    ucunda (ciltteki en aydınlık %3'ün düzeyi) ve siyahta sıfırdır: cildin ton aralığı
    //    daralmaz, yalnızca arası dolar.
    let person = if p.fullness > 0.0 {
        let mut m = masks.skin();
        m.d.par_iter_mut().zip(masks.hair.d.par_iter()).for_each(|(a, b)| *a = (*a + *b).min(1.0));
        let m = gauss_blur(&m, 2.0);
        let skin = masks.skin();
        let on_skin: Vec<f32> = l1.d.iter().zip(skin.d.iter()).filter(|(_, w)| **w > 0.5).map(|(v, _)| *v).collect();
        let hi = if on_skin.len() > 200 { crate::img::percentiles(on_skin.into_iter(), &[0.97])[0].clamp(0.35, 1.0) } else { 1.0 };
        l1.d.par_iter_mut().zip(m.d.par_iter()).for_each(|(o, w)| {
            let t = (*o / hi).min(1.0);
            let s = (std::f32::consts::PI * t).sin();
            *o = (*o - 0.085 * hi * p.fullness * w * s * s).clamp(0.0, 1.0);
        });
        Some(m)
    } else {
        None
    };

    // 4) Kazancı doğrusal ışıkta uygula, doygunluğu ayarla.
    let sat = 1.0 - 0.32 * p.saturation;
    let mut out = Rgb::new(src.w, src.h);
    out.d.par_iter_mut().enumerate().for_each(|(i, o)| {
        let c = lin.d[i];
        let y = LUMA[0] * c[0] + LUMA[1] * c[1] + LUMA[2] * c[2];
        let y2 = eotf(l1.d[i]);
        let gain = ((y2 + 1e-4) / (y + 1e-4)).clamp(0.2, 6.0);
        // Parlak uçlarda renk biraz daha solar (yalnızca "parlak uçlar" ayarı açıksa).
        let mut hs = sat * (1.0 - 0.22 * p.highlights * smoothstep(0.72, 1.0, l1.d[i]));
        if let Some(m) = &person {
            hs *= 1.0 + 0.20 * p.fullness * m.d[i];
        }
        let yy = y * gain;
        for k in 0..3 {
            let v = c[k] * gain;
            o[k] = oetf((yy + (v - yy) * hs).max(0.0)).clamp(0.0, 1.0);
        }
    });
    debug_assert_eq!(n, out.d.len());
    out
}
