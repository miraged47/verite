//! Cilde gerçekçi doku ekleme. Modelden bağımsızdır, anında hesaplanır.
//!
//! Gerçek cildin fotoğrafta görünen yapısı iki katmandır: gözenekler (küçük çukurlar; ortası
//! koyu, kenarı hafif aydınlık) ve cildin yüzeyindeki ince oluk ağı (çokgen biçimli küçük
//! plakaları ayıran sığ çizgiler). İkisi de burada sayısal olarak üretilir, yüzün boyutuna
//! göre ölçeklenir ve yalnızca parlaklığı çarparak eklenir: renk lekesi, çil, sivilce, kırışık
//! ya da yaşlanma eklenmez. Desen ortalaması sıfırdır, yani cildin tonu değişmez.
//!
//! Göz, kaş, dudak kenarı, burun deliği gibi belirgin yapılara ve cilt renginden belirgin
//! ayrılan yerlere (göz akı, iris, diş) doku konmaz. Gölgede az, parlak bölgede (gözeneklerin
//! en çok göründüğü yer) biraz daha fazla görünür.

use crate::filters::{gauss_blur, smoothstep};
use crate::img::{eotf, oetf, Plane, Rgb, LUMA};
use crate::seg::{FaceBox, Masks};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SkinParams {
    /// Eklenen dokunun gücü, 0..1.
    pub amount: f32,
    /// Gözenek ölçeği, 0..1. 0,5 yüz boyutuna göre doğal ölçektir; 0 yarısı, 1 iki katı.
    pub scale: f32,
}

impl Default for SkinParams {
    fn default() -> Self {
        Self { amount: 0.0, scale: 0.5 }
    }
}

/// Bir kez üretilen desen ve uygulama ağırlığı. Miktar değişince yeniden üretilmez.
pub struct SkinField {
    /// Ortalaması sıfır, standart sapması 1 olan doku deseni (cilt dışında 0).
    pub t: Plane,
    /// Dokunun konacağı yerler, 0..1.
    pub weight: Plane,
}

/// Gözenek aralığının yüz boyuna oranı. Yüz (alından çeneye) ~18 cm, gözenek aralığı ~0,6 mm.
const PORE_PER_FACE: f32 = 0.0034;

#[inline]
fn hash(x: i32, y: i32, s: u32) -> u32 {
    let mut h = (x as u32).wrapping_mul(0x8DA6_B343) ^ (y as u32).wrapping_mul(0xD816_3841) ^ s.wrapping_mul(0xCB1A_B31F);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    h
}

#[inline]
fn u01(h: u32) -> f32 {
    (h >> 8) as f32 / 16_777_216.0
}

/// Gözenekler: seyrek, düzensiz yerleşmiş küçük çukurlar. Her çukurun profili "Meksika şapkası"
/// biçimindedir (ortası koyu, kenarı hafif aydınlık); alan üzerinde integrali sıfırdır.
fn pores(u: f32, v: f32, seed: u32) -> f32 {
    let (i, j) = (u.floor() as i32, v.floor() as i32);
    let mut acc = 0f32;
    for dj in -1..=1 {
        for di in -1..=1 {
            let (ci, cj) = (i + di, j + dj);
            let h = hash(ci, cj, seed);
            if u01(h) > 0.8 {
                continue; // hücrelerin beşte biri boş: düzenli ızgara görünmesin
            }
            let px = ci as f32 + 0.15 + 0.7 * u01(hash(ci, cj, seed ^ 0x51ED_2701));
            let py = cj as f32 + 0.15 + 0.7 * u01(hash(ci, cj, seed ^ 0xA341_316C));
            let rad = 0.16 + 0.10 * u01(hash(ci, cj, seed ^ 0x9E37_79B9));
            let depth = 0.55 + 0.45 * u01(hash(ci, cj, seed ^ 0x68E3_1DA4));
            let (dx, dy) = (u - px, v - py);
            let uu = (dx * dx + dy * dy) / (2.0 * rad * rad);
            if uu < 12.0 {
                acc -= depth * (1.0 - uu) * (-uu).exp();
            }
        }
    }
    acc
}

/// İnce oluk ağı: hücresel gürültünün (F2 − F1) sıfır çizgileri. Hücreler hafif uzatılmıştır;
/// cildin gerilim yönünde uzayan plakaları gibi.
fn furrows(u: f32, v: f32, seed: u32) -> f32 {
    let (i, j) = (u.floor() as i32, v.floor() as i32);
    let (mut f1, mut f2) = (f32::MAX, f32::MAX);
    for dj in -1..=1 {
        for di in -1..=1 {
            let (ci, cj) = (i + di, j + dj);
            let px = ci as f32 + u01(hash(ci, cj, seed));
            let py = cj as f32 + u01(hash(ci, cj, seed ^ 0x2545_F491));
            let d = ((u - px).powi(2) + (v - py).powi(2)).sqrt();
            if d < f1 {
                f2 = f1;
                f1 = d;
            } else if d < f2 {
                f2 = d;
            }
        }
    }
    // Kesit profili tek boyutlu Meksika şapkası: oluk koyu, iki yanı hafif aydınlık, ortalama sıfır.
    let x = (f2 - f1) / 0.14;
    -(1.0 - x * x) * (-0.5 * x * x).exp()
}

/// Değer gürültüsü (ince, düzensiz alt doku).
fn grain(u: f32, v: f32, seed: u32) -> f32 {
    let (i, j) = (u.floor() as i32, v.floor() as i32);
    let (fu, fv) = (u - i as f32, v - j as f32);
    let s = |t: f32| t * t * (3.0 - 2.0 * t);
    let (su, sv) = (s(fu), s(fv));
    let r = |a: i32, b: i32| u01(hash(a, b, seed)) * 2.0 - 1.0;
    let a = r(i, j) + (r(i + 1, j) - r(i, j)) * su;
    let b = r(i, j + 1) + (r(i + 1, j + 1) - r(i, j + 1)) * su;
    a + (b - a) * sv
}

/// `sp` piksel gözenek aralığında desen.
fn pattern(x: f32, y: f32, sp: f32, seed: u32) -> f32 {
    let p = pores(x / sp, y / sp, seed);
    // Oluk ağı: 25° döndürülmüş, bir yönde %35 uzatılmış hücreler. Ağ her yerde aynı belirginlikte
    // olursa sürüngen pulu gibi okunur; geniş ölçekli bir gürültüyle yer yer silikleştirilir.
    let (c, s) = (0.906f32, 0.423f32);
    let cell = 1.8 * sp;
    let (ru, rv) = ((x * c + y * s) / cell, (-x * s + y * c) / (cell * 1.35));
    let f = furrows(ru, rv, seed ^ 0x7F4A_7C15);
    let patch = (0.5 + 0.5 * grain(x / (9.0 * sp), y / (9.0 * sp), seed ^ 0x3C6E_F372)).powi(2);
    let g = grain(x / (0.7 * sp), y / (0.7 * sp), seed ^ 0x1B87_3593);
    p + 0.22 * patch * f + 0.3 * g
}

/// Piksel başına ölçek düzeyi (k: aralık = 2^(k/2) piksel). Her yüzün aralığı en yakın düzeye
/// yuvarlanır; böylece bir yüzün içinde tek bir desen vardır, geçiş yalnızca yüzler arasında olur.
fn level_map(w: usize, h: usize, faces: &[FaceBox], scale: f32) -> Plane {
    let mult = 2f32.powf((scale.clamp(0.0, 1.0) - 0.5) * 2.0);
    let face_px = |f: &FaceBox| ((f.x1 - f.x0) * w as f32).max((f.y1 - f.y0) * h as f32);
    let level = |px: f32| (2.0 * (px * PORE_PER_FACE * mult).max(0.25).log2()).round();
    let biggest = faces.iter().map(face_px).fold(0.0f32, f32::max);
    // Yüz yoksa (yalnızca el, kol): karenin boyuna göre kaba bir tahmin.
    let base = if biggest > 0.0 { level(biggest) } else { level(w.max(h) as f32 * 0.25) };
    let (lw, lh) = ((w / 8).max(4), (h / 8).max(4));
    let mut m = Plane::new(lw, lh, base);
    for f in faces {
        let k = level(face_px(f));
        let (fw, fh) = (f.x1 - f.x0, f.y1 - f.y0);
        let x0 = (((f.x0 - 0.6 * fw) * lw as f32).floor().max(0.0)) as usize;
        let x1 = (((f.x1 + 0.6 * fw) * lw as f32).ceil() as usize).min(lw);
        let y0 = (((f.y0 - 0.5 * fh) * lh as f32).floor().max(0.0)) as usize;
        let y1 = (((f.y1 + 1.4 * fh) * lh as f32).ceil() as usize).min(lh);
        for y in y0..y1 {
            for x in x0..x1 {
                let v = &mut m.d[y * lw + x];
                *v = if *v == base { k } else { v.min(k) };
            }
        }
    }
    let m = gauss_blur(&m, 1.2);
    let mut out = Plane::new(w, h, 0.0);
    let (fx, fy) = (lw as f32 / w as f32, lh as f32 / h as f32);
    out.d.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let sy = (y as f32 + 0.5) * fy - 0.5;
        for (x, o) in row.iter_mut().enumerate() {
            *o = m.sample((x as f32 + 0.5) * fx - 0.5, sy);
        }
    });
    out
}

/// Desen ve ağırlık haritası. `src` kaynak görüntü, `masks` onunla aynı çözünürlükte.
pub fn skin_field(src: &Rgb, masks: &Masks, scale: f32, seed: u32) -> SkinField {
    let (w, h) = (src.w, src.h);
    assert_eq!((masks.w, masks.h), (w, h));
    let skin = gauss_blur(&masks.skin(), 1.0);

    // Cildin ortanca rengi (renk oranları: parlaklıktan bağımsız).
    let chroma = |p: &[f32; 3]| {
        let s = p[0] + p[1] + p[2] + 1e-4;
        (p[0] / s, p[1] / s)
    };
    let mut rs = Vec::new();
    let mut gs = Vec::new();
    let mut i = 0;
    while i < w * h {
        let y = LUMA[0] * src.d[i][0] + LUMA[1] * src.d[i][1] + LUMA[2] * src.d[i][2];
        if masks.face.d[i].max(masks.body.d[i]) > 0.8 && (0.08..0.92).contains(&y) {
            let (r, g) = chroma(&src.d[i]);
            rs.push(r);
            gs.push(g);
        }
        i += 3;
    }
    let med = |v: &mut Vec<f32>| {
        if v.is_empty() {
            return None;
        }
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        Some(v[v.len() / 2])
    };
    let ref_c = med(&mut rs).zip(med(&mut gs));

    // Belirgin yapılar (göz, kaş, dudak kenarı, burun deliği): kaynağın eğim büyüklüğü.
    let l = gauss_blur(&src.luma(), 1.0);
    let mut st = Plane::new(w, h, 0.0);
    st.d.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let ym = y.saturating_sub(1);
        let yp = (y + 1).min(h - 1);
        for x in 0..w {
            let xm = x.saturating_sub(1);
            let xp = (x + 1).min(w - 1);
            let gx = (l.d[y * w + xp] - l.d[y * w + xm]) * 0.5;
            let gy = (l.d[yp * w + x] - l.d[ym * w + x]) * 0.5;
            row[x] = smoothstep(0.045, 0.10, (gx * gx + gy * gy).sqrt());
        }
    });
    let st = gauss_blur(&st, 2.0).map(|v| (v * 1.6).min(1.0));

    let levels = level_map(w, h, &masks.faces, scale);
    let mut t = Plane::new(w, h, 0.0);
    let mut weight = Plane::new(w, h, 0.0);
    t.d.par_chunks_mut(w).zip(weight.d.par_chunks_mut(w)).enumerate().for_each(|(y, (trow, wrow))| {
        for x in 0..w {
            let i = y * w + x;
            let sk = skin.d[i] * (1.0 - masks.hair.d[i]).max(0.0);
            if sk < 0.002 {
                continue;
            }
            let like = match ref_c {
                Some((r0, g0)) => {
                    let (r, g) = chroma(&src.d[i]);
                    1.0 - smoothstep(0.06, 0.12, ((r - r0).powi(2) + (g - g0).powi(2)).sqrt())
                }
                None => 1.0,
            };
            let k = levels.d[i];
            let k0 = k.floor();
            let f = k - k0;
            let sp0 = 2f32.powf(k0 * 0.5);
            let sp = 2f32.powf(k * 0.5);
            // Bir pikselden küçük gözenek fotoğrafta görünmez.
            let vis = smoothstep(0.9, 2.0, sp);
            let wv = sk * like * (1.0 - st.d[i]) * vis;
            if wv < 0.002 {
                continue;
            }
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let mut v = pattern(px, py, sp0, seed.wrapping_add(k0 as i32 as u32));
            if f > 0.002 {
                let v1 = pattern(px, py, sp0 * std::f32::consts::SQRT_2, seed.wrapping_add(k0 as i32 as u32 + 1));
                v = v * (1.0 - f) + v1 * f;
            }
            trow[x] = v;
            wrow[x] = wv;
        }
    });
    // Deseni ortalaması sıfır, sapması bir olacak biçimde ölçekle (konacağı yerlerden ölçülür).
    // Oluk ağının kesit dağılımı simetrik olmadığından ham ortalama hafif eksidedir; bırakılsa
    // cilt bir miktar koyulaşırdı.
    let (mut s1, mut s2, mut n) = (0f64, 0f64, 0f64);
    for (tv, wv) in t.d.iter().zip(weight.d.iter()) {
        if *wv > 0.2 {
            s1 += *tv as f64;
            s2 += (*tv as f64).powi(2);
            n += 1.0;
        }
    }
    if n > 50.0 {
        let mean = (s1 / n) as f32;
        let sd = ((s2 / n - (s1 / n).powi(2)).max(0.0).sqrt() as f32).max(1e-4);
        t.d.par_iter_mut().zip(weight.d.par_iter()).for_each(|(v, w)| {
            if *w > 0.0 {
                *v = (*v - mean) / sd;
            }
        });
    }
    SkinField { t, weight }
}

/// Dokuyu görüntüye ekler: doğrusal ışıkta parlaklığı çarpar, renge dokunmaz.
pub fn apply_skin(img: &Rgb, f: &SkinField, amount: f32) -> Rgb {
    assert_eq!((img.w, img.h), (f.t.w, f.t.h));
    let a = amount.clamp(0.0, 1.0) * 0.085;
    if a <= 0.0 {
        return img.clone();
    }
    Rgb {
        w: img.w,
        h: img.h,
        d: img
            .d
            .par_iter()
            .enumerate()
            .map(|(i, p)| {
                let wv = f.weight.d[i];
                if wv <= 0.0 {
                    return *p;
                }
                let lin = [eotf(p[0]), eotf(p[1]), eotf(p[2])];
                let y = LUMA[0] * lin[0] + LUMA[1] * lin[1] + LUMA[2] * lin[2];
                // Derin gölgede görünmez, parlak cilt bölgesinde (parlama) daha belirgindir.
                let vis = smoothstep(0.003, 0.05, y) * (1.0 + 0.6 * smoothstep(0.2, 0.65, y));
                let m = (1.0 + a * vis * wv * f.t.d[i]).clamp(0.7, 1.35);
                [oetf(lin[0] * m), oetf(lin[1] * m), oetf(lin[2] * m)]
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face_scene(w: usize, h: usize) -> (Rgb, Masks) {
        let mut src = Rgb::new(w, h);
        for p in src.d.iter_mut() {
            *p = [0.72, 0.52, 0.42];
        }
        let mut m = Masks::empty(w, h);
        // Sol yarı cilt, sağ yarı arka plan.
        for y in 0..h {
            for x in 0..w / 2 {
                m.face.d[y * w + x] = 1.0;
            }
        }
        m.faces = vec![FaceBox { x0: 0.0, y0: 0.0, x1: 0.5, y1: 1.0, area: 0.5 }];
        (src, m)
    }

    /// Doku yalnızca ciltte görünür, cildin ortalama tonunu ve rengini değiştirmez.
    #[test]
    fn texture_is_local_and_tone_neutral() {
        let (w, h) = (640usize, 640usize);
        let (src, m) = face_scene(w, h);
        let f = skin_field(&src, &m, 0.5, 7);
        let out = apply_skin(&src, &f, 1.0);
        let region = |x0: usize, x1: usize| {
            let mut s = [0f64; 3];
            let mut v = 0f64;
            let mut n = 0f64;
            for y in 40..h - 40 {
                for x in x0..x1 {
                    let p = out.d[y * w + x];
                    for c in 0..3 {
                        s[c] += p[c] as f64;
                    }
                    v += ((p[1] - src.d[y * w + x][1]) as f64).powi(2);
                    n += 1.0;
                }
            }
            ([s[0] / n, s[1] / n, s[2] / n], (v / n).sqrt())
        };
        let (mean_skin, dev_skin) = region(40, w / 2 - 40);
        let (_, dev_bg) = region(w / 2 + 40, w - 40);
        assert!(dev_skin > 0.008, "ciltte doku yok: {dev_skin}");
        assert!(dev_bg < 1e-6, "arka plana doku taştı: {dev_bg}");
        for c in 0..3 {
            assert!((mean_skin[c] - src.d[0][c] as f64).abs() < 0.004, "ton kaydı (kanal {c}): {:?}", mean_skin);
        }
        // Renk oranı korunur: doku yalnızca parlaklıktır.
        let p = out.d[(h / 2) * w + w / 4];
        let r0 = src.d[0][0] / src.d[0][1];
        assert!(((p[0] / p[1]) - r0).abs() < 0.03, "renk değişti");
    }

    /// Yüz küçüldükçe gözenek aralığı da küçülür; bir pikselin altında doku konmaz.
    #[test]
    fn texture_follows_face_size() {
        let (w, h) = (400usize, 400usize);
        let (src, mut m) = face_scene(w, h);
        m.faces = vec![FaceBox { x0: 0.0, y0: 0.0, x1: 0.2, y1: 0.2, area: 0.02 }]; // 80 px yüz
        let f = skin_field(&src, &m, 0.5, 7);
        let total: f32 = f.weight.d.iter().sum();
        assert!(total < 1.0, "küçük yüze doku kondu: {total}");
    }
}
