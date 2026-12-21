//! Görselin ölçümü: HDR düzeyi, cilt dokusu eksikliği, yüz ışığının sertliği.
//! Ölçümler arayüzde gösterilir ve "Otomatik" ayarların kaynağıdır.

use crate::filters::{gauss_blur, masked_blur};
use crate::img::{percentiles, Plane, Rgb};
use crate::seg::Masks;
use crate::tone::{decompose, lightness};
use serde::Serialize;

#[derive(Clone, Debug, Default, Serialize)]
pub struct Stats {
    pub width: usize,
    pub height: usize,
    /// Parlaklık aralığı: %98 - %2 (0..1).
    pub tonal_spread: f32,
    /// Siyaha yakın (<%4) ve beyaza yakın (>%94) alan oranları.
    pub deep_shadow: f32,
    pub near_white: f32,
    /// Orta ölçekli yerel kontrast (clarity bandının ortalama genliği).
    pub local_contrast: f32,
    /// Ortalama renk doygunluğu (0..1).
    pub saturation: f32,
    /// Cilt, saç oranı (görsel alanına göre) ve yüz sayısı.
    pub skin_area: f32,
    pub hair_area: f32,
    pub face_count: usize,
    /// En büyük yüzün uzun kenarı (piksel, özgün çözünürlükte).
    pub face_px: f32,
    /// Ciltteki ince doku genliği (düşükse cilt pürüzsüz/plastik).
    pub skin_texture: f32,
    /// Yüzdeki aydınlık-gölge farkı (geniş ölçekli, 0..1).
    pub face_ratio: f32,
    /// Ciltte parlama oranı.
    pub skin_shine: f32,
    /// 0..1 puanlar.
    pub hdr_score: f32,
    pub plastic_score: f32,
    pub harsh_light_score: f32,
    /// Kaynağın kanal başına bit derinliği (8, 16, 32); 0: bilinmiyor.
    pub source_bits: u32,
    /// Kaynak 8 bit olduğu için basamakları genişletildi mi.
    pub depth_expanded: bool,
}

fn ramp(x: f32, lo: f32, hi: f32) -> f32 {
    ((x - lo) / (hi - lo)).clamp(0.0, 1.0)
}

/// `src`: özgün görsel (sRGB kodlu). `masks`: analiz çözünürlüğündeki maskeler.
pub fn measure(src: &Rgb, masks: &Masks) -> Stats {
    let a = src.resize(masks.w, masks.h);
    let lin = a.to_linear();
    let l = lightness(&lin);
    let n = l.d.len().max(1);
    let step = (n / 200_000).max(1);

    let pr = percentiles(l.d.iter().step_by(step).cloned(), &[0.02, 0.5, 0.98]);
    let tonal_spread = pr[2] - pr[0];
    let deep_shadow = l.d.iter().filter(|v| **v < 0.04).count() as f32 / n as f32;
    let near_white = l.d.iter().filter(|v| **v > 0.94).count() as f32 / n as f32;

    let layers = decompose(&l);
    // Clarity bandı: düz (gökyüzü, duvar) alanlar ortalamayı düşürmesin diye üst yarı ortalaması.
    let mid_abs: Vec<f32> = (0..n).step_by(step).map(|i| (layers.mid.d[i] - layers.base.d[i]).abs()).collect();
    let mp = percentiles(mid_abs.iter().cloned(), &[0.75, 0.9]);
    let local_contrast = 0.5 * (mp[0] + mp[1]);

    let mut sat_sum = 0f64;
    let mut sat_w = 0f64;
    for p in a.d.iter().step_by(step) {
        let mx = p[0].max(p[1]).max(p[2]);
        let mn = p[0].min(p[1]).min(p[2]);
        if mx > 0.08 {
            let wgt = mx as f64;
            sat_sum += ((mx - mn) / mx) as f64 * wgt;
            sat_w += wgt;
        }
    }
    let saturation = if sat_w > 0.0 { (sat_sum / sat_w) as f32 } else { 0.0 };

    let skin = masks.skin();
    let skin_area = skin.mean();
    let hair_area = masks.hair.mean();

    // Cilt dokusu: analiz çözünürlüğü yerine özgün çözünürlükte, en büyük yüzün içinden ölçülür.
    let mut skin_texture = 0.0f32;
    let mut face_ratio = 0.0f32;
    let mut skin_shine = 0.0f32;
    let mut face_px = 0.0f32;
    if let Some(f) = masks.faces.first() {
        let (w, h) = (src.w as f32, src.h as f32);
        face_px = ((f.x1 - f.x0) * w).max((f.y1 - f.y0) * h);
        let x0 = ((f.x0 * w) as usize).min(src.w.saturating_sub(8));
        let y0 = ((f.y0 * h) as usize).min(src.h.saturating_sub(8));
        let x1 = ((f.x1 * w).ceil() as usize).clamp((x0 + 8).min(src.w), src.w);
        let y1 = ((f.y1 * h).ceil() as usize).clamp((y0 + 8).min(src.h), src.h);
        let (cw, ch) = (x1 - x0, y1 - y0);
        let crop = src.crop(x0, y0, cw, ch);
        // Ölçüm ölçeği: yüz 512 piksel olacak şekilde (doku genliği ölçeğe bağlıdır).
        let s = (512.0 / face_px).min(1.0);
        let (tw, th) = (((cw as f32 * s) as usize).max(8), ((ch as f32 * s) as usize).max(8));
        let c = crop.resize(tw, th);
        let cl = lightness(&c.to_linear());
        let mface = crop_mask(&masks.face, f.x0, f.y0, f.x1, f.y1).resize(tw, th);
        let fine = cl.zip(&gauss_blur(&cl, 1.6), |a, b| a - b);
        // Kaş, kirpik, dudak çizgisi gibi kenarları dışarıda bırak: yalnızca düz cilt.
        let smooth = gauss_blur(&cl, 6.0);
        let coarse = gauss_blur(&cl.zip(&smooth, |a, b| (a - b).abs()), 6.0);
        let mut acc = 0f64;
        let mut wsum = 0f64;
        let mut shine_n = 0f64;
        for i in 0..fine.d.len() {
            let wgt = (mface.d[i] * (1.0 - ramp(coarse.d[i], 0.02, 0.05))) as f64;
            acc += (fine.d[i] * fine.d[i]) as f64 * wgt;
            wsum += wgt;
            if mface.d[i] > 0.5 && cl.d[i] > 0.82 {
                shine_n += 1.0;
            }
        }
        if wsum > 50.0 {
            skin_texture = (acc / wsum).sqrt() as f32;
        }
        let fsum: f32 = mface.d.iter().sum();
        if fsum > 50.0 {
            skin_shine = (shine_n / fsum as f64) as f32;
            let large = masked_blur(&cl, &mface, tw.max(th) as f32 * 0.14);
            let vals = large.d.iter().zip(&mface.d).filter(|(_, m)| **m > 0.6).map(|(v, _)| *v);
            let pp = percentiles(vals, &[0.08, 0.92]);
            face_ratio = pp[1] - pp[0];
        }
    }

    // Yerel kontrast ana göstergedir: gerçek fotoğraflarda da ton aralığı geniştir, o yüzden
    // aralığın ağırlığı düşüktür.
    let hdr_score =
        (0.60 * ramp(local_contrast, 0.035, 0.075) + 0.15 * ramp(tonal_spread, 0.80, 0.98) + 0.25 * ramp(saturation, 0.38, 0.65)).clamp(0.0, 1.0);
    // Doku ölçülemediyse (yüz yok ya da çok küçük) puan belirsizdir: orta kabul edilir.
    let plastic_score = if masks.faces.is_empty() || skin_texture <= 0.0 || face_px < 180.0 { 0.5 } else { 1.0 - ramp(skin_texture, 0.006, 0.018) };
    let harsh_light_score =
        if masks.faces.is_empty() { 0.0 } else { (0.75 * ramp(face_ratio, 0.10, 0.34) + 0.25 * ramp(skin_shine, 0.01, 0.12)).clamp(0.0, 1.0) };

    Stats {
        width: src.w,
        height: src.h,
        tonal_spread,
        deep_shadow,
        near_white,
        local_contrast,
        saturation,
        skin_area,
        hair_area,
        face_count: masks.faces.len(),
        face_px,
        skin_texture,
        face_ratio,
        skin_shine,
        hdr_score,
        plastic_score,
        harsh_light_score,
        source_bits: 0,
        depth_expanded: false,
    }
}

fn crop_mask(m: &Plane, x0: f32, y0: f32, x1: f32, y1: f32) -> Plane {
    let px0 = ((x0 * m.w as f32) as usize).min(m.w - 1);
    let py0 = ((y0 * m.h as f32) as usize).min(m.h - 1);
    let px1 = ((x1 * m.w as f32).ceil() as usize).clamp(px0 + 1, m.w);
    let py1 = ((y1 * m.h as f32).ceil() as usize).clamp(py0 + 1, m.h);
    let (w, h) = (px1 - px0, py1 - py0);
    let mut out = Plane::new(w, h, 0.0);
    for y in 0..h {
        out.d[y * w..(y + 1) * w].copy_from_slice(&m.d[(py0 + y) * m.w + px0..(py0 + y) * m.w + px1]);
    }
    out
}
