//! Telefon kamerası katmanı: mercek yumuşaklığı, hafif renk saçılması, köşe kararması ve
//! sensör gürültüsü. Hepsi doğrusal ışıkta uygulanır. Keskinleştirme yoktur: amaç
//! "üzerinde oynanmamış ham kare" görüntüsüdür.

use crate::filters::gauss_blur;
use crate::img::{oetf, Plane, Rgb};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraParams {
    /// Mercek/sensör yumuşaklığı, 0..1.
    pub softness: f32,
    /// Sensör gürültüsü, 0..1.
    pub noise: f32,
    /// Kenarlarda renk saçılması, 0..1.
    pub fringe: f32,
    /// Köşe kararması, 0..1.
    pub vignette: f32,
    pub seed: u32,
}

impl Default for CameraParams {
    fn default() -> Self {
        Self { softness: 0.25, noise: 0.25, fringe: 0.15, vignette: 0.0, seed: 11 }
    }
}

impl CameraParams {
    pub fn is_identity(&self) -> bool {
        self.softness <= 0.0 && self.noise <= 0.0 && self.fringe <= 0.0 && self.vignette <= 0.0
    }
}

struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self {
        let mut r = Rng(seed ^ 0x9E37_79B9_7F4A_7C15);
        r.next();
        r.next();
        r
    }
    #[inline]
    fn next(&mut self) -> u64 {
        // splitmix64
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// Yaklaşık standart normal: tek 64 bitlik sayının dört 16 bitlik parçasının toplamı.
    /// (Irwin–Hall; ardından gelen yumuşatma dağılımı Gauss'a daha da yaklaştırır.)
    #[inline]
    fn normal(&mut self) -> f32 {
        let r = self.next();
        let s = (r & 0xFFFF) + ((r >> 16) & 0xFFFF) + ((r >> 32) & 0xFFFF) + (r >> 48);
        // Dört tekdüze [0,65535] toplamı: ortalama 131070, standart sapma 65536/sqrt(3).
        (s as f32 - 131_070.0) * (1.732_050_8 / 65_536.0)
    }
}

/// Birim varyanslı gürültü düzlemi. `sigma` > 0 ise hafifçe yumuşatılır; `coarse` > 1 ise
/// düşük çözünürlükte üretilip büyütülür (iri taneli renk gürültüsü için, çok daha hızlı).
fn noise_plane(w: usize, h: usize, seed: u64, sigma: f32, coarse: usize) -> Plane {
    let (nw, nh) = if coarse > 1 { (w.div_ceil(coarse) + 1, h.div_ceil(coarse) + 1) } else { (w, h) };
    let mut p = Plane::new(nw, nh, 0.0);
    p.d.par_chunks_mut(nw).enumerate().for_each(|(y, row)| {
        let mut r = Rng::new(seed.wrapping_mul(0x1000_0001).wrapping_add(y as u64 * 0x9E37));
        for v in row.iter_mut() {
            *v = r.normal();
        }
    });
    let mut b = if sigma >= 0.2 { gauss_blur(&p, sigma) } else { p };
    if coarse > 1 {
        let mut up = Plane::new(w, h, 0.0);
        let f = 1.0 / coarse as f32;
        up.d.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            let sy = y as f32 * f;
            for (x, o) in row.iter_mut().enumerate() {
                *o = b.sample(x as f32 * f, sy);
            }
        });
        b = up;
    }
    // Yumuşatma ve büyütme varyansı düşürür; ölçerek yeniden birim varyansa getir.
    let n = b.d.len().max(1) as f64;
    let var = b.d.par_iter().map(|v| (*v as f64) * (*v as f64)).sum::<f64>() / n;
    let k = if var > 1e-12 { (1.0 / var.sqrt()) as f32 } else { 1.0 };
    b.d.par_iter_mut().for_each(|v| *v *= k);
    b
}

/// Kanalı görüntü merkezine göre `scale` oranında büyütür/küçültür (yanal renk saçılması).
fn radial_scale(p: &Plane, scale: f32) -> Plane {
    let (w, h) = (p.w, p.h);
    let cx = (w as f32 - 1.0) * 0.5;
    let cy = (h as f32 - 1.0) * 0.5;
    let mut out = Plane::new(w, h, 0.0);
    out.d.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let sy = cy + (y as f32 - cy) / scale;
        for (x, o) in row.iter_mut().enumerate() {
            *o = p.sample(cx + (x as f32 - cx) / scale, sy);
        }
    });
    out
}

/// Girdi ve çıktı sRGB kodludur.
pub fn apply_camera(src: &Rgb, p: &CameraParams) -> Rgb {
    if p.is_identity() {
        return src.clone();
    }
    let (w, h) = (src.w, src.h);
    let long = w.max(h) as f32;
    let lin = src.to_linear();
    let mut ch: Vec<Plane> = (0..3).map(|c| lin.channel(c)).collect();

    // Renk saçılması: kırmızı ve mavi kanal çok az farklı büyütmeyle gelir.
    if p.fringe > 0.0 {
        let k = 0.0011 * p.fringe;
        let (r, b) = rayon::join(|| radial_scale(&ch[0], 1.0 + k), || radial_scale(&ch[2], 1.0 - k));
        ch[0] = r;
        ch[2] = b;
    }

    // Mercek + sensör yumuşaklığı. Piksel cinsinden; büyük karelerde orantılı artar.
    if p.softness > 0.0 {
        let sigma = p.softness * 1.25 * (long / 2400.0).clamp(0.6, 2.2);
        if sigma >= 0.2 {
            ch = ch.par_iter().map(|c| gauss_blur(c, sigma)).collect();
        }
    }

    // Gürültü: parlaklığa bağlı (foton) + sabit (okuma) bileşen. Parlaklık gürültüsü ince,
    // renk gürültüsü daha iri tanelidir (telefon işlemcisinin bıraktığı tipik iz).
    let noise = if p.noise > 0.0 {
        let s = p.seed as u64;
        let fine = (0.55 * (long / 2400.0).clamp(0.7, 1.8)).max(0.4);
        let grain = ((long / 2400.0).clamp(0.7, 1.8) * 3.0).round().max(2.0) as usize;
        let planes: Vec<Plane> = [(1u64, fine, 1usize), (2, 0.6, grain), (3, 0.6, grain)]
            .par_iter()
            .map(|(k, sg, co)| noise_plane(w, h, s.wrapping_mul(977).wrapping_add(*k), *sg, *co))
            .collect();
        Some(planes)
    } else {
        None
    };

    let cx = (w as f32 - 1.0) * 0.5;
    let cy = (h as f32 - 1.0) * 0.5;
    let rmax2 = cx * cx + cy * cy;
    let n2 = p.noise * p.noise;
    let mut out = Rgb::new(w, h);
    out.d.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (x, o) in row.iter_mut().enumerate() {
            let i = y * w + x;
            let mut v = [ch[0].d[i], ch[1].d[i], ch[2].d[i]];
            if p.vignette > 0.0 {
                let dx = x as f32 - cx;
                let dy = y as f32 - cy;
                let r2 = (dx * dx + dy * dy) / rmax2.max(1.0);
                let g = 1.0 - 0.38 * p.vignette * r2.powf(1.2);
                v[0] *= g;
                v[1] *= g;
                v[2] *= g;
            }
            if let Some(np) = &noise {
                let l = np[0].d[i];
                let c1 = np[1].d[i];
                let c2 = np[2].d[i];
                let nz = [l + 0.55 * c1, l - 0.28 * c1 - 0.28 * c2, l + 0.55 * c2];
                for c in 0..3 {
                    let x0 = v[c].max(0.0);
                    // Okuma gürültüsü tabanı çok düşük tutulur: tam siyahta gürültü sıfıra
                    // kırpılınca ortalama yükselir, bu da siyahları kaldırırdı.
                    let sd = (n2 * (0.0009 * x0 + 0.000_000_6)).sqrt();
                    v[c] = x0 + nz[c] * sd;
                }
            }
            *o = [oetf(v[0].max(0.0)).min(1.0), oetf(v[1].max(0.0)).min(1.0), oetf(v[2].max(0.0)).min(1.0)];
        }
    });
    out
}
