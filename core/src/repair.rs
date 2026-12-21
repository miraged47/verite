//! Ton onarımı: işlem zincirinin kaybettirdiği ton eğrisini ve gölgeleri geri getirir, sonra
//! isteğe bağlı gama ve kontrast uygular.
//!
//! HDR izlenimi, yerel kontrastın genel kontrasta göre abartılı olmasından doğar. Burada geri
//! getirilen şey yalnızca geniş ölçekli tondur (siyah noktası, gama, genel kontrast) ve orta
//! ölçekli gölgelerin koyu tarafıdır; ince ve orta ölçekli parlak ayrıntı (gözenek kabartması,
//! çıtır mikro kontrast, parlayan kenarlar) geri getirilmez. Böylece yeni doku yerinde kalır,
//! ton aralığı kaynağınki kadar geniş olur ve görüntü yeniden HDR'a dönmez.
//!
//! 1. Ton telafisi: sonucun geniş ölçekli parlaklık dağılımı kaynağınkine eşlenir. Düzeltme
//!    kenar korumalı taban katmanından okunur ve her piksele aynı miktarda eklenir; yerel
//!    ayrıntının genliği değişmez, hale oluşmaz.
//! 2. Gölge derinliği: kaynakta çevresinden koyu olan orta ölçekli bölgeler (göz çukuru, burun
//!    altı, elmacık gölgesi) sonuçta açılmışsa kaynaktaki derinliğe doğru geri koyulaştırılır.
//!    Hiçbir yer kaynaktakinden koyu olmaz; parlak taraf geri getirilmez.
//! 3. Gama ve kontrast: iki yönlü. Siyah ve beyaz uçlar sabittir, kırpma olmaz.

use crate::filters::{gauss_blur, guided, smoothstep};
use crate::img::{eotf, oetf, Plane, Rgb, LUMA};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RepairParams {
    /// Ton telafisi, 0..1: geniş ölçekli tonun kaynağınkine ne kadar geri getirileceği.
    pub compensate: f32,
    /// Gölge derinliği, 0..1: açılmış orta ölçekli gölgelerin ne kadar geri koyulaşacağı.
    pub shadows: f32,
    /// Gama, -1..1. Pozitif orta tonları koyulaştırır (dolgunlaştırır), negatif açar.
    pub gamma: f32,
    /// Kontrast, -1..1. Uç noktalar sabit kalır.
    pub contrast: f32,
}

impl Default for RepairParams {
    /// Varsayılan: hiçbir şey yapmaz (eski ayar dosyaları aynı sonucu verir).
    fn default() -> Self {
        Self { compensate: 0.0, shadows: 0.0, gamma: 0.0, contrast: 0.0 }
    }
}

impl RepairParams {
    pub fn is_identity(&self) -> bool {
        self.compensate <= 0.0 && self.shadows <= 0.0 && self.gamma == 0.0 && self.contrast == 0.0
    }
}

/// Kaynaktan bir kez hesaplanan başvuru: taban katmanının dağılımı ve orta ölçekli bant.
pub struct ToneRef {
    pub base_q: Vec<f32>,
    pub band: Plane,
    /// Kaynağın algısal parlaklığı: gölge onarımı hiçbir yeri bundan koyu yapmaz.
    pub l: Plane,
}

const NQ: usize = 257;
/// Gölge bandı (piksel): gözenekten iri, yüzün genel ışığından ince.
const BAND: (f32, f32) = (4.0, 24.0);

/// Algısal parlaklık: doğrusal parlaklığın sRGB kodlu hâli.
fn lightness(img: &Rgb) -> Plane {
    Plane {
        w: img.w,
        h: img.h,
        d: img
            .d
            .par_iter()
            .map(|p| oetf(LUMA[0] * eotf(p[0]) + LUMA[1] * eotf(p[1]) + LUMA[2] * eotf(p[2])))
            .collect(),
    }
}

fn base_of(l: &Plane) -> Plane {
    let r = ((l.w.max(l.h) as f32 * 0.022).round() as usize).max(4);
    guided(l, l, r, 0.012)
}

fn band_of(l: &Plane) -> Plane {
    let (a, b) = rayon::join(|| gauss_blur(l, BAND.0), || gauss_blur(l, BAND.1));
    a.zip(&b, |x, y| x - y)
}

fn quantiles(p: &Plane) -> Vec<f32> {
    let stride = (p.d.len() / 1_000_000).max(1);
    let mut v: Vec<f32> = p.d.iter().step_by(stride).copied().filter(|x| x.is_finite()).collect();
    if v.is_empty() {
        return (0..NQ).map(|i| i as f32 / (NQ - 1) as f32).collect();
    }
    v.par_sort_unstable_by(|a, b| a.partial_cmp(b).unwrap());
    (0..NQ).map(|i| v[((v.len() - 1) * i) / (NQ - 1)]).collect()
}

pub fn tone_ref(src: &Rgb) -> ToneRef {
    let l = lightness(src);
    let (base, band) = rayon::join(|| base_of(&l), || band_of(&l));
    ToneRef { base_q: quantiles(&base), band, l }
}

/// Düzeltme eğrisi: `v` taban parlaklığındaki piksele eklenecek miktar (129 noktalık tablo).
fn correction(q_out: &[f32], q_src: &[f32]) -> Vec<f32> {
    const N: usize = 129;
    // q_out kesin artan olsun (aynı değerli dilimler birleşir).
    let mut xs: Vec<f32> = Vec::with_capacity(NQ);
    let mut ys: Vec<f32> = Vec::with_capacity(NQ);
    for i in 0..q_out.len() {
        if xs.last().map_or(true, |l| q_out[i] > *l + 1e-5) {
            xs.push(q_out[i]);
            ys.push(q_src[i]);
        }
    }
    if xs.len() < 2 {
        return vec![0.0; N];
    }
    let interp = |v: f32| -> f32 {
        // Verinin dışında düzeltme uçlara (0 ve 1) doğru sıfıra iner.
        if v <= xs[0] {
            let d = ys[0] - xs[0];
            return if xs[0] > 1e-4 { d * (v / xs[0]) } else { d };
        }
        let n = xs.len() - 1;
        if v >= xs[n] {
            let d = ys[n] - xs[n];
            return if xs[n] < 1.0 - 1e-4 { d * ((1.0 - v) / (1.0 - xs[n])) } else { d };
        }
        let k = xs.partition_point(|x| *x <= v).clamp(1, n);
        let t = (v - xs[k - 1]) / (xs[k] - xs[k - 1]).max(1e-6);
        ys[k - 1] + (ys[k] - ys[k - 1]) * t - v
    };
    let raw: Vec<f32> = (0..N).map(|i| interp(i as f32 / (N - 1) as f32)).collect();
    // Pürüzsüzleştir, sınırla, eğri azalmasın.
    let mut d: Vec<f32> = (0..N)
        .map(|i| {
            let (a, b) = (i.saturating_sub(3), (i + 3).min(N - 1));
            let s: f32 = raw[a..=b].iter().sum();
            (s / (b - a + 1) as f32).clamp(-0.15, 0.15)
        })
        .collect();
    d[0] = d[0].max(0.0); // siyah, sıfırın altına itilmez
    d[N - 1] = d[N - 1].min(0.0);
    let mut prev = f32::MIN;
    for (i, v) in d.iter_mut().enumerate() {
        let x = i as f32 / (N - 1) as f32;
        let t = (x + *v).max(prev);
        *v = t - x;
        prev = t;
    }
    d
}

#[inline]
fn table(d: &[f32], v: f32) -> f32 {
    let x = v.clamp(0.0, 1.0) * (d.len() - 1) as f32;
    let i = (x as usize).min(d.len() - 2);
    let f = x - i as f32;
    d[i] + (d[i + 1] - d[i]) * f
}

/// Uç noktaları sabit kontrast eğrisi (`a` > 1 artırır). Pivotta eğim süreklidir.
#[inline]
fn contrast_curve(x: f32, p: f32, a: f32) -> f32 {
    if x < p {
        p * (x / p).max(0.0).powf(a)
    } else {
        1.0 - (1.0 - p) * ((1.0 - x) / (1.0 - p)).max(0.0).powf(a)
    }
}

pub fn apply_repair(img: &Rgb, r: &ToneRef, p: &RepairParams) -> Rgb {
    if p.is_identity() {
        return img.clone();
    }
    assert_eq!((img.w, img.h), (r.band.w, r.band.h));
    let l0 = lightness(img);
    let mut l = l0.clone();

    // 1) Ton telafisi.
    if p.compensate > 0.0 {
        let base = base_of(&l);
        let d = correction(&quantiles(&base), &r.base_q);
        let c = p.compensate.clamp(0.0, 1.0);
        l.d.par_iter_mut().zip(base.d.par_iter()).for_each(|(v, b)| *v += c * table(&d, *b));
    }

    // 2) Gölge derinliği.
    if p.shadows > 0.0 {
        let bo = band_of(&l);
        let k = p.shadows.clamp(0.0, 1.0);
        l.d.par_iter_mut().enumerate().for_each(|(i, v)| {
            let bs = r.band.d[i];
            // Yalnızca gerçek gölgeler: kaynakta çevresinden belirgin koyu olan yerler. Parlak
            // bir şeyin çevresindeki ince koyu halka (HDR halesi) bu eşiğin altında kalır.
            let wsh = smoothstep(-0.015, -0.05, bs);
            if wsh > 0.0 && *v > r.l.d[i] {
                let rec = (bs - bo.d[i]).min(0.0).max(-0.12);
                // Kaynaktakinden koyu olmaz.
                *v = (*v + k * wsh * rec).max(r.l.d[i]);
            }
        });
    }

    // 3) Kontrast ve gama.
    if p.contrast != 0.0 || p.gamma != 0.0 {
        let pivot = {
            let q = quantiles(&l);
            q[NQ / 2].clamp(0.2, 0.6)
        };
        let a = 2f32.powf(0.75 * p.contrast.clamp(-1.0, 1.0));
        let g = 2f32.powf(0.6 * p.gamma.clamp(-1.0, 1.0));
        l.d.par_iter_mut().for_each(|v| {
            let mut x = v.clamp(0.0, 1.0);
            if a != 1.0 {
                x = contrast_curve(x, pivot, a);
            }
            if g != 1.0 {
                x = x.powf(g);
            }
            *v = x;
        });
    }

    // Kazancı doğrusal ışıkta uygula: renk oranları korunur.
    Rgb {
        w: img.w,
        h: img.h,
        d: img
            .d
            .par_iter()
            .enumerate()
            .map(|(i, px)| {
                let (a, b) = (l0.d[i], l.d[i].clamp(0.0, 1.0));
                if (a - b).abs() < 1e-7 {
                    return *px;
                }
                let gain = ((eotf(b) + 1e-5) / (eotf(a) + 1e-5)).clamp(0.05, 20.0);
                [oetf(eotf(px[0]) * gain), oetf(eotf(px[1]) * gain), oetf(eotf(px[2]) * gain)]
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(n: usize, seed: u32) -> Vec<f32> {
        let mut s = seed;
        (0..n)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                (s as f32 / u32::MAX as f32) - 0.5
            })
            .collect()
    }

    fn gray(w: usize, h: usize, f: impl Fn(usize, usize) -> f32) -> Rgb {
        let mut im = Rgb::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let v = f(x, y).clamp(0.0, 1.0);
                im.d[y * w + x] = [v; 3];
            }
        }
        im
    }

    fn fine_rms(im: &Rgb) -> f32 {
        let l = lightness(im);
        let b = l.zip(&gauss_blur(&l, 1.5), |a, m| a - m);
        let n = b.d.len() as f64;
        (b.d.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / n).sqrt() as f32
    }

    /// Soldurulmuş bir sonuç (siyahı kalkmış, kontrastı düşmüş) kaynağın ton dağılımına geri
    /// gelir; yerel ayrıntının genliği ise yeniden büyütülmez (HDR'a dönüş yok).
    #[test]
    fn compensation_restores_tone_not_local_contrast() {
        let (w, h) = (384usize, 384usize);
        let nz = noise(w * h, 9);
        let src = gray(w, h, |x, y| 0.03 + 0.85 * (x as f32 / w as f32).powf(1.3) * (0.5 + 0.5 * y as f32 / h as f32) + 0.06 * nz[y * w + x]);
        let faded = gray(w, h, |x, y| 0.12 + 0.7 * src.d[y * w + x][0]);
        let r = tone_ref(&src);
        let out = apply_repair(&faded, &r, &RepairParams { compensate: 1.0, ..Default::default() });
        let (qs, qf, qo) = (quantiles(&lightness(&src)), quantiles(&lightness(&faded)), quantiles(&lightness(&out)));
        for &i in &[13usize, 64, 128, 192, 243] {
            assert!((qo[i] - qs[i]).abs() < 0.03, "dilim {i}: kaynak {} soluk {} sonuç {}", qs[i], qf[i], qo[i]);
        }
        let (rf, ro) = (fine_rms(&faded), fine_rms(&out));
        assert!(ro < rf * 1.15, "yerel ayrıntı büyütüldü: {rf} → {ro}");
        // Aynı görüntüde telafi hiçbir şey yapmaz.
        let same = apply_repair(&src, &r, &RepairParams { compensate: 1.0, ..Default::default() });
        let worst = src.d.iter().zip(same.d.iter()).map(|(a, b)| (a[0] - b[0]).abs()).fold(0f32, f32::max);
        assert!(worst < 0.02, "kendine eşlemede kayma: {worst}");
    }

    /// Açılmış gölge geri koyulaşır; açılmış parlak bölge geri getirilmez; hiçbir yer kaynaktan
    /// koyu olmaz.
    #[test]
    fn shadow_depth_only_darkens_back_to_source() {
        let (w, h) = (256usize, 256usize);
        let blob = |x: usize, y: usize, cx: f32, cy: f32| (-(((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)) / (2.0 * 9.0 * 9.0))).exp();
        let src = gray(w, h, |x, y| 0.5 - 0.25 * blob(x, y, 80.0, 128.0) + 0.25 * blob(x, y, 176.0, 128.0));
        let flat = gray(w, h, |x, y| 0.5 - 0.10 * blob(x, y, 80.0, 128.0) + 0.10 * blob(x, y, 176.0, 128.0));
        let r = tone_ref(&src);
        let out = apply_repair(&flat, &r, &RepairParams { shadows: 1.0, ..Default::default() });
        let at = |im: &Rgb, x: usize| im.d[128 * w + x][0];
        assert!(at(&out, 80) < at(&flat, 80) - 0.08, "gölge geri gelmedi: {} → {}", at(&flat, 80), at(&out, 80));
        assert!((at(&out, 176) - at(&flat, 176)).abs() < 0.005, "parlak taraf değişti");
        // Girdide zaten kaynaktan koyu olan yerler dışında hiçbir piksel kaynağın altına inmez.
        for i in 0..w * h {
            assert!(out.d[i][0] >= src.d[i][0].min(flat.d[i][0]) - 0.002, "kaynaktan koyu oldu");
        }
    }

    /// Gama ve kontrast iki yönde de çalışır; siyah ve beyaz sabittir, sıra bozulmaz.
    #[test]
    fn gamma_and_contrast_keep_endpoints() {
        let (w, h) = (256usize, 4usize);
        let src = gray(w, h, |x, _| x as f32 / (w - 1) as f32);
        let r = tone_ref(&src);
        for (g, c) in [(0.8f32, 0.0f32), (-0.8, 0.0), (0.0, 0.9), (0.0, -0.9), (0.5, 0.5)] {
            let out = apply_repair(&src, &r, &RepairParams { gamma: g, contrast: c, ..Default::default() });
            let row: Vec<f32> = (0..w).map(|x| out.d[x][0]).collect();
            assert!(row[0] < 0.002 && row[w - 1] > 0.998, "uçlar kaydı ({g},{c}): {} {}", row[0], row[w - 1]);
            assert!(row.windows(2).all(|p| p[1] >= p[0] - 1e-5), "sıra bozuldu ({g},{c})");
        }
        let mid = |g: f32, c: f32| apply_repair(&src, &r, &RepairParams { gamma: g, contrast: c, ..Default::default() }).d[100][0];
        assert!(mid(0.8, 0.0) < src.d[100][0] - 0.03, "pozitif gama koyulaştırmadı");
        assert!(mid(-0.8, 0.0) > src.d[100][0] + 0.03, "negatif gama açmadı");
        assert!(mid(0.0, 0.9) < src.d[100][0] - 0.01, "kontrast pivot altını koyulaştırmadı");
    }
}
