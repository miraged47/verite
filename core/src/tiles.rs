//! Büyük görsellerin modele sığacak karolara bölünmesi ve sonuçların birleştirilmesi.

use crate::img::Rgb;

/// Modelin kabul ettiği boyut katı.
pub const MULTIPLE: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tile {
    /// Karonun görseldeki sol üst köşesi (yansıtmalı dolgu varsa negatif olabilir).
    pub x: i64,
    pub y: i64,
    pub w: usize,
    pub h: usize,
}

fn round_up(v: usize) -> usize {
    v.div_ceil(MULTIPLE) * MULTIPLE
}

fn axis(len: usize, tile: usize, overlap: usize) -> (Vec<i64>, usize) {
    if len <= tile {
        // Tek karo: boyut 16'nın katına yuvarlanır, fazlası iki yana yansıtılarak doldurulur.
        let t = round_up(len).max(MULTIPLE * 4);
        let pad = (t - len) as i64;
        return (vec![-(pad / 2)], t);
    }
    let step = tile - overlap;
    let n = (len - overlap).div_ceil(step).max(2);
    let pos = (0..n).map(|i| (((len - tile) as f64) * i as f64 / (n - 1) as f64).round() as i64).collect();
    (pos, tile)
}

/// Karo planı. `tile` 16'nın katı olmalıdır.
pub fn plan(w: usize, h: usize, tile: usize, overlap: usize) -> Vec<Tile> {
    let tile = round_up(tile.max(256));
    let (xs, tw) = axis(w, tile, overlap);
    let (ys, th) = axis(h, tile, overlap);
    let mut out = Vec::with_capacity(xs.len() * ys.len());
    for &y in &ys {
        for &x in &xs {
            out.push(Tile { x, y, w: tw, h: th });
        }
    }
    out
}

pub fn extract(src: &Rgb, t: &Tile) -> Rgb {
    src.crop_reflect(t.x, t.y, t.w, t.h)
}

/// Tek eksende karo ağırlığı: komşu karoyla örtüşen bölgenin ortasındaki dar bir şeritte
/// yumuşak geçiş, geri kalanında 0 ya da 1. Geçişi dar tutmak, iki farklı dokunun
/// ortalaması yüzünden oluşan "silik şerit" etkisini azaltır.
fn axis_weight(i: i64, pos: i64, size: usize, len: usize, positions: &[i64]) -> f32 {
    let local = (i - pos) as f32 + 0.5;
    let mut w = 1.0f32;
    let ramp = 40.0f32;
    // Sol/üst komşu
    if let Some(prev) = positions.iter().filter(|p| **p < pos).max() {
        let ov = (*prev + size as i64 - pos) as f32; // örtüşme genişliği
        if ov > 0.0 {
            let mid = ov * 0.5;
            let r = ramp.min(ov);
            w = w.min(((local - (mid - r * 0.5)) / r).clamp(0.0, 1.0));
        }
    }
    // Sağ/alt komşu
    if let Some(next) = positions.iter().filter(|p| **p > pos).min() {
        let ov = (pos + size as i64 - *next) as f32;
        if ov > 0.0 {
            let mid = size as f32 - ov * 0.5;
            let r = ramp.min(ov);
            w = w.min((((mid + r * 0.5) - local) / r).clamp(0.0, 1.0));
        }
    }
    let _ = len;
    w
}

/// Karoları tek görselde birleştirir.
///
/// `base` verilirse (modele giden görüntü), karolar ona göre fark olarak birleştirilir ve
/// geçiş şeridinde farkın genliği korunur: iki bağımsız dokunun düz ortalaması genliği
/// yaklaşık %30 düşürür ve dikiş boyunca "silik şerit" bırakır; fark, ağırlıkların kareleri
/// toplamının köküne bölünerek bu telafi edilir.
pub fn assemble(w: usize, h: usize, tiles: &[Tile], results: &[Rgb], base: Option<&Rgb>) -> Rgb {
    assert_eq!(tiles.len(), results.len());
    let mut xs: Vec<i64> = tiles.iter().map(|t| t.x).collect();
    xs.sort();
    xs.dedup();
    let mut ys: Vec<i64> = tiles.iter().map(|t| t.y).collect();
    ys.sort();
    ys.dedup();
    let mut acc = vec![[0f32; 3]; w * h];
    let mut wsum = vec![0f32; w * h];
    let mut w2sum = vec![0f32; w * h];
    for (t, r) in tiles.iter().zip(results) {
        assert_eq!((r.w, r.h), (t.w, t.h), "karo boyutu beklenenden farklı");
        let wx: Vec<f32> = (0..t.w).map(|i| axis_weight(t.x + i as i64, t.x, t.w, w, &xs)).collect();
        let wy: Vec<f32> = (0..t.h).map(|i| axis_weight(t.y + i as i64, t.y, t.h, h, &ys)).collect();
        for yy in 0..t.h {
            let gy = t.y + yy as i64;
            if gy < 0 || gy >= h as i64 {
                continue;
            }
            for xx in 0..t.w {
                let gx = t.x + xx as i64;
                if gx < 0 || gx >= w as i64 {
                    continue;
                }
                let wgt = wx[xx] * wy[yy];
                if wgt <= 0.0 {
                    continue;
                }
                let i = gy as usize * w + gx as usize;
                let mut p = r.d[yy * t.w + xx];
                if let Some(b) = base {
                    let q = b.d[i];
                    p = [p[0] - q[0], p[1] - q[1], p[2] - q[2]];
                }
                acc[i][0] += p[0] * wgt;
                acc[i][1] += p[1] * wgt;
                acc[i][2] += p[2] * wgt;
                wsum[i] += wgt;
                w2sum[i] += wgt * wgt;
            }
        }
    }
    let mut out = Rgb::new(w, h);
    for i in 0..w * h {
        if wsum[i] <= 0.0 {
            if let Some(b) = base {
                out.d[i] = b.d[i];
            }
            continue;
        }
        match base {
            Some(b) => {
                let k = 1.0 / (w2sum[i].sqrt() / wsum[i]).max(1e-3) / wsum[i];
                let q = b.d[i];
                out.d[i] = [q[0] + acc[i][0] * k, q[1] + acc[i][1] * k, q[2] + acc[i][2] * k];
            }
            None => out.d[i] = [acc[i][0] / wsum[i], acc[i][1] / wsum[i], acc[i][2] / wsum[i]],
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_covers_and_roundtrips() {
        for &(w, h) in &[(1664usize, 2496usize), (1024, 1024), (700, 513), (3840, 2160), (1025, 300), (5000, 4000), (64, 64)] {
            let tiles = plan(w, h, 1024, 128);
            for t in &tiles {
                assert_eq!(t.w % MULTIPLE, 0);
                assert_eq!(t.h % MULTIPLE, 0);
                assert!(t.w <= 1024 && t.h <= 1024);
            }
            // Bir renk geçişi görseli: karolara böl, birleştir, aynısını geri al.
            let mut src = Rgb::new(w, h);
            for y in 0..h {
                for x in 0..w {
                    src.d[y * w + x] = [x as f32 / w as f32, y as f32 / h as f32, ((x * 7 + y * 3) % 97) as f32 / 97.0];
                }
            }
            let parts: Vec<Rgb> = tiles.iter().map(|t| extract(&src, t)).collect();
            let back = assemble(w, h, &tiles, &parts, None);
            let back2 = assemble(w, h, &tiles, &parts, Some(&src));
            let mut max = 0f32;
            for i in 0..w * h {
                for c in 0..3 {
                    max = max.max((back.d[i][c] - src.d[i][c]).abs());
                    max = max.max((back2.d[i][c] - src.d[i][c]).abs());
                }
            }
            assert!(max < 1e-5, "{}x{} fark {}", w, h, max);
        }
    }

    #[test]
    fn seam_keeps_texture_amplitude() {
        // Düz gri zemin + her karoda bağımsız gürültü: dikişte genlik düşmemeli.
        let (w, h) = (1664usize, 1024usize);
        let base = Rgb { w, h, d: vec![[0.5; 3]; w * h] };
        let tiles = plan(w, h, 1024, 128);
        assert!(tiles.len() >= 2);
        let mut seed = 12345u32;
        let mut rnd = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed as f32 / u32::MAX as f32) - 0.5
        };
        let parts: Vec<Rgb> = tiles
            .iter()
            .map(|t| {
                let mut r = extract(&base, t);
                for p in r.d.iter_mut() {
                    let n = rnd() * 0.2;
                    *p = [p[0] + n, p[1] + n, p[2] + n];
                }
                r
            })
            .collect();
        let out = assemble(w, h, &tiles, &parts, Some(&base));
        let std_cols = |x0: usize, x1: usize| -> f32 {
            let mut s = 0f64;
            let mut n = 0f64;
            for y in 100..900 {
                for x in x0..x1 {
                    let v = (out.d[y * w + x][0] - 0.5) as f64;
                    s += v * v;
                    n += 1.0;
                }
            }
            (s / n).sqrt() as f32
        };
        let far = std_cols(200, 400);
        let seam = std_cols(822, 842); // 640..1024 örtüşmesinin ortası
        assert!((seam / far - 1.0).abs() < 0.08, "dikiş {seam} uzak {far}");
    }
}
