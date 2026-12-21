//! Temel süzgeçler: kutu, Gauss, kılavuzlu (kenar korumalı) süzgeç, maskeli bulanıklaştırma.

use crate::img::Plane;
use rayon::prelude::*;

/// Kenarları tekrarlayan kutu ortalaması, yarıçap `r` (pencere 2r+1). O(n).
pub fn box_blur(p: &Plane, r: usize) -> Plane {
    if r == 0 || p.w == 0 || p.h == 0 {
        return p.clone();
    }
    let (w, h) = (p.w, p.h);
    let norm = 1.0 / (2 * r + 1) as f32;
    // Yatay
    let mut tmp = vec![0f32; w * h];
    tmp.par_chunks_mut(w).enumerate().for_each(|(y, out)| {
        let row = &p.d[y * w..(y + 1) * w];
        let mut acc = 0f32;
        let ri = r as i64;
        for i in -ri..=ri {
            acc += row[i.clamp(0, w as i64 - 1) as usize];
        }
        for x in 0..w {
            out[x] = acc * norm;
            let add = (x as i64 + ri + 1).clamp(0, w as i64 - 1) as usize;
            let sub = (x as i64 - ri).clamp(0, w as i64 - 1) as usize;
            acc += row[add] - row[sub];
        }
    });
    // Dikey: sütun şeritleri paralel
    let mut out = vec![0f32; w * h];
    let strip = 64usize;
    let strips: Vec<(usize, Vec<f32>)> = (0..w)
        .step_by(strip)
        .collect::<Vec<_>>()
        .into_par_iter()
        .map(|x0| {
            let x1 = (x0 + strip).min(w);
            let sw = x1 - x0;
            let mut res = vec![0f32; sw * h];
            let mut acc = vec![0f32; sw];
            let ri = r as i64;
            for i in -ri..=ri {
                let yy = i.clamp(0, h as i64 - 1) as usize;
                let row = &tmp[yy * w + x0..yy * w + x1];
                for (a, v) in acc.iter_mut().zip(row) {
                    *a += *v;
                }
            }
            for y in 0..h {
                let o = &mut res[y * sw..(y + 1) * sw];
                for (ov, a) in o.iter_mut().zip(&acc) {
                    *ov = *a * norm;
                }
                let add = (y as i64 + ri + 1).clamp(0, h as i64 - 1) as usize;
                let sub = (y as i64 - ri).clamp(0, h as i64 - 1) as usize;
                let ra = &tmp[add * w + x0..add * w + x1];
                let rs = &tmp[sub * w + x0..sub * w + x1];
                for ((a, va), vs) in acc.iter_mut().zip(ra).zip(rs) {
                    *a += *va - *vs;
                }
            }
            (x0, res)
        })
        .collect();
    for (x0, res) in strips {
        let sw = res.len() / h;
        for y in 0..h {
            out[y * w + x0..y * w + x0 + sw].copy_from_slice(&res[y * sw..(y + 1) * sw]);
        }
    }
    Plane { w, h, d: out }
}

fn gauss_kernel(sigma: f32) -> Vec<f32> {
    let r = (sigma * 3.0).ceil().max(1.0) as usize;
    let mut k: Vec<f32> = (0..=2 * r)
        .map(|i| {
            let d = i as f32 - r as f32;
            (-d * d / (2.0 * sigma * sigma)).exp()
        })
        .collect();
    let s: f32 = k.iter().sum();
    k.iter_mut().for_each(|v| *v /= s);
    k
}

/// Gauss bulanıklaştırma. Küçük sigmalarda gerçek çekirdek, büyüklerde üç kutu geçişi.
pub fn gauss_blur(p: &Plane, sigma: f32) -> Plane {
    if sigma < 0.2 || p.w == 0 || p.h == 0 {
        return p.clone();
    }
    if sigma > 5.0 {
        // Üç kutu geçişi Gauss'a çok yakındır: her kutunun varyansı (w²-1)/12.
        let wideal = ((12.0 * sigma * sigma / 3.0) + 1.0).sqrt();
        let r = (((wideal - 1.0) / 2.0).round() as usize).max(1);
        let a = box_blur(p, r);
        let b = box_blur(&a, r);
        return box_blur(&b, r);
    }
    let k = gauss_kernel(sigma);
    let r = (k.len() / 2) as i64;
    let (w, h) = (p.w, p.h);
    let mut tmp = vec![0f32; w * h];
    tmp.par_chunks_mut(w).enumerate().for_each(|(y, out)| {
        let row = &p.d[y * w..(y + 1) * w];
        for x in 0..w {
            let mut acc = 0f32;
            if (x as i64) >= r && (x as i64) < w as i64 - r {
                let base = x - r as usize;
                for (i, kv) in k.iter().enumerate() {
                    acc += row[base + i] * kv;
                }
            } else {
                for (i, kv) in k.iter().enumerate() {
                    let xx = (x as i64 + i as i64 - r).clamp(0, w as i64 - 1) as usize;
                    acc += row[xx] * kv;
                }
            }
            out[x] = acc;
        }
    });
    let mut out = vec![0f32; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, o)| {
        for (i, kv) in k.iter().enumerate() {
            let yy = (y as i64 + i as i64 - r).clamp(0, h as i64 - 1) as usize;
            let row = &tmp[yy * w..(yy + 1) * w];
            for (ov, v) in o.iter_mut().zip(row) {
                *ov += *v * kv;
            }
        }
    });
    Plane { w, h, d: out }
}

/// Kılavuzlu süzgeç (He ve ark.). `guide` kenarları korunarak `src` yumuşatılır.
/// Büyük yarıçaplarda hız için alt örnekleme kullanılır.
pub fn guided(guide: &Plane, src: &Plane, r: usize, eps: f32) -> Plane {
    assert_eq!((guide.w, guide.h), (src.w, src.h));
    let s = (r / 4).clamp(1, 8);
    if s <= 1 {
        let (a, b) = guided_coeffs(guide, src, r.max(1), eps);
        return Plane {
            w: guide.w,
            h: guide.h,
            d: (0..guide.d.len()).into_par_iter().map(|i| a.d[i] * guide.d[i] + b.d[i]).collect(),
        };
    }
    let (lw, lh) = ((guide.w / s).max(1), (guide.h / s).max(1));
    let gl = guide.resize(lw, lh);
    let sl = src.resize(lw, lh);
    let (a, b) = guided_coeffs(&gl, &sl, (r / s).max(1), eps);
    let (w, h) = (guide.w, guide.h);
    let fx = lw as f32 / w as f32;
    let fy = lh as f32 / h as f32;
    let mut out = vec![0f32; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let sy = (y as f32 + 0.5) * fy - 0.5;
        for (x, o) in row.iter_mut().enumerate() {
            let sx = (x as f32 + 0.5) * fx - 0.5;
            *o = a.sample(sx, sy) * guide.d[y * w + x] + b.sample(sx, sy);
        }
    });
    Plane { w, h, d: out }
}

fn guided_coeffs(i: &Plane, p: &Plane, r: usize, eps: f32) -> (Plane, Plane) {
    let mean_i = box_blur(i, r);
    let mean_p = box_blur(p, r);
    let corr_ii = box_blur(&i.zip(i, |a, b| a * b), r);
    let corr_ip = box_blur(&i.zip(p, |a, b| a * b), r);
    let n = i.d.len();
    let mut a = Plane::new(i.w, i.h, 0.0);
    let mut b = Plane::new(i.w, i.h, 0.0);
    a.d.par_iter_mut().zip(b.d.par_iter_mut()).enumerate().for_each(|(k, (av, bv))| {
        let var = corr_ii.d[k] - mean_i.d[k] * mean_i.d[k];
        let cov = corr_ip.d[k] - mean_i.d[k] * mean_p.d[k];
        *av = cov / (var + eps);
        *bv = mean_p.d[k] - *av * mean_i.d[k];
    });
    debug_assert_eq!(n, a.d.len());
    (box_blur(&a, r), box_blur(&b, r))
}

/// Yalnızca maskenin içindeki değerleri kullanan Gauss ortalaması: blur(x·m)/blur(m).
pub fn masked_blur(x: &Plane, m: &Plane, sigma: f32) -> Plane {
    let num = gauss_blur(&x.zip(m, |a, b| a * b), sigma);
    let den = gauss_blur(m, sigma);
    Plane {
        w: x.w,
        h: x.h,
        d: (0..x.d.len())
            .into_par_iter()
            .map(|i| if den.d[i] > 1e-4 { num.d[i] / den.d[i] } else { x.d[i] })
            .collect(),
    }
}

/// Yumuşak eşik: 0..1 arasında pürüzsüz geçiş.
#[inline]
pub fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
