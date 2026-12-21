//! Görseldeki insanları parçalara ayıran gömülü model: saç, yüz cildi, vücut cildi, kıyafet.
//!
//! Model: MediaPipe "selfie multiclass" (Apache 2.0), ONNX'e çevrilmiş hâli uygulamanın
//! içine gömülüdür ve saf Rust ile (tract) çalışır; ağ ya da kurulum gerektirmez.
//! Küçük yüzleri de yakalamak için görsel birkaç ölçekte karolara bölünerek taranır.

use crate::filters::{guided, smoothstep};
use crate::img::{Plane, Rgb};
use anyhow::Result;
use rayon::prelude::*;
use tract_onnx::prelude::*;

pub const SEG_ONNX: &[u8] = include_bytes!("../../assets/seg.onnx");
pub const SEG_SIZE: usize = 256;
pub const SEG_CLASSES: usize = 6;
/// Maskelerin tutulduğu çözünürlük (uzun kenar).
pub const MASK_SIDE: usize = 1024;

const C_HAIR: usize = 1;
const C_BODY: usize = 2;
const C_FACE: usize = 3;
const C_CLOTH: usize = 4;

type Runnable = Arc<TypedRunnableModel>;

pub struct Segmenter {
    model: Runnable,
}

/// Analiz çözünürlüğünde yumuşak (0..1) maskeler.
#[derive(Clone, Debug)]
pub struct Masks {
    pub w: usize,
    pub h: usize,
    pub hair: Plane,
    pub face: Plane,
    pub body: Plane,
    pub cloth: Plane,
    pub faces: Vec<FaceBox>,
}

/// Bulunan bir yüz; koordinatlar 0..1 aralığında (görsel boyutuna oranla).
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct FaceBox {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    /// Görsel alanına oranla yüz cildi alanı.
    pub area: f32,
}

impl Masks {
    pub fn empty(w: usize, h: usize) -> Masks {
        Masks {
            w,
            h,
            hair: Plane::new(w, h, 0.0),
            face: Plane::new(w, h, 0.0),
            body: Plane::new(w, h, 0.0),
            cloth: Plane::new(w, h, 0.0),
            faces: vec![],
        }
    }
    /// Yüz + vücut cildi.
    pub fn skin(&self) -> Plane {
        self.face.zip(&self.body, |a, b| (a + b).min(1.0))
    }
    /// İnsan olan her şey (cilt, saç, kıyafet).
    pub fn person(&self) -> Plane {
        let mut p = self.skin();
        for (i, v) in p.d.iter_mut().enumerate() {
            *v = (*v + self.hair.d[i] + self.cloth.d[i]).min(1.0);
        }
        p
    }
    pub fn resized(&self, w: usize, h: usize) -> Masks {
        Masks {
            w,
            h,
            hair: self.hair.resize(w, h),
            face: self.face.resize(w, h),
            body: self.body.resize(w, h),
            cloth: self.cloth.resize(w, h),
            faces: self.faces.clone(),
        }
    }
    /// Görsel alanına oranla kapsama (0..1).
    pub fn coverage(&self) -> (f32, f32, f32) {
        (self.skin().mean(), self.hair.mean(), self.cloth.mean())
    }
}

struct Level {
    acc: Vec<[f32; SEG_CLASSES]>,
    wsum: Vec<f32>,
}

impl Segmenter {
    pub fn new() -> Result<Self> {
        let mut rd = std::io::Cursor::new(SEG_ONNX);
        let model = tract_onnx::onnx()
            .model_for_read(&mut rd)?
            .with_input_fact(0, f32::fact([1, SEG_SIZE, SEG_SIZE, 3]).into())?
            .into_optimized()?
            .into_runnable()?;
        Ok(Self { model })
    }

    /// `rgb`: 256*256*3 değer (0..1, sRGB kodlu). 256*256*6 olasılık döndürür.
    fn probs(&self, rgb: Vec<f32>) -> Result<Vec<f32>> {
        let t = tract_ndarray::Array4::from_shape_vec((1, SEG_SIZE, SEG_SIZE, 3), rgb)?;
        let out = self.model.run(tvec!(Tensor::from(t).into()))?;
        let v = out[0].try_as_plain_ram()?;
        let mut p = v.as_slice::<f32>()?.to_vec();
        for px in p.chunks_exact_mut(SEG_CLASSES) {
            let m = px.iter().cloned().fold(f32::MIN, f32::max);
            let mut s = 0f32;
            for v in px.iter_mut() {
                *v = (*v - m).exp();
                s += *v;
            }
            for v in px.iter_mut() {
                *v /= s;
            }
        }
        Ok(p)
    }

    /// Bir bölgeyi (analiz görselindeki x0,y0,w,h) modelden geçirir.
    fn run_region(&self, a: &Rgb, x0: usize, y0: usize, w: usize, h: usize) -> Result<Vec<f32>> {
        let mut input = vec![0f32; SEG_SIZE * SEG_SIZE * 3];
        let sx = w as f32 / SEG_SIZE as f32;
        let sy = h as f32 / SEG_SIZE as f32;
        // Küçültürken örtüşmeyi azaltmak için kutu içinden 2x2 örnek alınır.
        let taps: &[(f32, f32)] = if sx > 1.5 || sy > 1.5 {
            &[(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)]
        } else {
            &[(0.5, 0.5)]
        };
        input.par_chunks_mut(SEG_SIZE * 3).enumerate().for_each(|(y, row)| {
            for x in 0..SEG_SIZE {
                let mut acc = [0f32; 3];
                for (tx, ty) in taps {
                    let fx = x0 as f32 + (x as f32 + tx) * sx - 0.5;
                    let fy = y0 as f32 + (y as f32 + ty) * sy - 0.5;
                    let p = sample_rgb(a, fx, fy);
                    acc[0] += p[0];
                    acc[1] += p[1];
                    acc[2] += p[2];
                }
                let n = taps.len() as f32;
                row[x * 3] = acc[0] / n;
                row[x * 3 + 1] = acc[1] / n;
                row[x * 3 + 2] = acc[2] / n;
            }
        });
        self.probs(input)
    }

    /// `gate_people`: bir karonun cilt/saç bulgusu yalnızca yüzün yanında saç ya da kıyafet de
    /// varsa kabul edilir (tek başına duran lekeler çoğunlukla yanlış alarmdır).
    fn run_level(&self, a: &Rgb, side: usize, single_stretch: bool, gate_people: bool) -> Result<Level> {
        let (w, h) = (a.w, a.h);
        let mut regions: Vec<(usize, usize, usize, usize)> = vec![];
        if single_stretch {
            regions.push((0, 0, w, h));
        } else {
            let side = side.min(w).min(h).max(8);
            let positions = |len: usize| -> Vec<usize> {
                if len <= side {
                    return vec![0];
                }
                let n = ((len - side) as f32 / (side as f32 * 0.5)).ceil() as usize + 1;
                (0..n).map(|i| ((len - side) as f32 * i as f32 / (n - 1) as f32).round() as usize).collect()
            };
            for y in positions(h) {
                for x in positions(w) {
                    regions.push((x, y, side, side));
                }
            }
        }
        let results: Vec<Result<Vec<f32>>> =
            regions.par_iter().map(|&(x, y, rw, rh)| self.run_region(a, x, y, rw, rh)).collect();
        let mut lvl = Level { acc: vec![[0.0; SEG_CLASSES]; w * h], wsum: vec![0.0; w * h] };
        for (reg, res) in regions.iter().zip(results) {
            let mut probs = res?;
            if gate_people {
                let npx = (SEG_SIZE * SEG_SIZE) as f32;
                let (mut face, mut hair, mut other) = (0f32, 0f32, 0f32);
                for px in probs.chunks_exact(SEG_CLASSES) {
                    face += (px[C_FACE] > 0.6) as u8 as f32;
                    hair += (px[C_HAIR] > 0.6) as u8 as f32;
                    other += (px[C_BODY] > 0.6 || px[C_CLOTH] > 0.6) as u8 as f32;
                }
                let ok = face / npx > 0.004 && (hair / npx > 0.003 || other / npx > 0.01);
                if !ok {
                    for px in probs.chunks_exact_mut(SEG_CLASSES) {
                        px[0] = 1.0;
                        px[1..].iter_mut().for_each(|v| *v = 0.0);
                    }
                }
            }
            let (x0, y0, rw, rh) = *reg;
            let fx = SEG_SIZE as f32 / rw as f32;
            let fy = SEG_SIZE as f32 / rh as f32;
            for yy in 0..rh {
                let wy = window(yy, rh, y0 == 0, y0 + rh >= h);
                let sy = ((yy as f32 + 0.5) * fy - 0.5).clamp(0.0, (SEG_SIZE - 1) as f32);
                let iy0 = sy.floor() as usize;
                let iy1 = (iy0 + 1).min(SEG_SIZE - 1);
                let ty = sy - iy0 as f32;
                for xx in 0..rw {
                    let wx = window(xx, rw, x0 == 0, x0 + rw >= w);
                    let wgt = wx * wy;
                    let sx = ((xx as f32 + 0.5) * fx - 0.5).clamp(0.0, (SEG_SIZE - 1) as f32);
                    let ix0 = sx.floor() as usize;
                    let ix1 = (ix0 + 1).min(SEG_SIZE - 1);
                    let tx = sx - ix0 as f32;
                    let idx = (y0 + yy) * w + x0 + xx;
                    let p00 = &probs[(iy0 * SEG_SIZE + ix0) * SEG_CLASSES..];
                    let p01 = &probs[(iy0 * SEG_SIZE + ix1) * SEG_CLASSES..];
                    let p10 = &probs[(iy1 * SEG_SIZE + ix0) * SEG_CLASSES..];
                    let p11 = &probs[(iy1 * SEG_SIZE + ix1) * SEG_CLASSES..];
                    let a = &mut lvl.acc[idx];
                    for c in 0..SEG_CLASSES {
                        let v = (p00[c] * (1.0 - tx) + p01[c] * tx) * (1.0 - ty) + (p10[c] * (1.0 - tx) + p11[c] * tx) * ty;
                        a[c] += v * wgt;
                    }
                    lvl.wsum[idx] += wgt;
                }
            }
        }
        for (a, ws) in lvl.acc.iter_mut().zip(&lvl.wsum) {
            if *ws > 0.0 {
                for c in a.iter_mut() {
                    *c /= *ws;
                }
            } else {
                *a = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0];
            }
        }
        Ok(lvl)
    }

    /// Görseli analiz edip maskeleri üretir.
    pub fn segment(&self, src: &Rgb) -> Result<Masks> {
        let a = src.fit(MASK_SIDE);
        let (w, h) = (a.w, a.h);
        let short = w.min(h);
        let long = w.max(h);

        // Kaba düzey: bütün görsel + (en-boy oranı belirginse) kısa kenar kareleri.
        let l0 = self.run_level(&a, 0, true, false)?;
        let l1 = if long as f32 / short as f32 > 1.2 { Some(self.run_level(&a, short, false, false)?) } else { None };
        // İnce düzey: küçük yüzler için yarım kenarlı kareler.
        let l2 = self.run_level(&a, (short / 2).max(96), false, true)?;

        let n = w * h;
        let mut hair = vec![0f32; n];
        let mut face = vec![0f32; n];
        let mut body = vec![0f32; n];
        let mut cloth = vec![0f32; n];
        for i in 0..n {
            let mut c = l0.acc[i];
            if let Some(l1) = &l1 {
                // Kısa kenar kareleri bütün görselle aynı güvenilirlikte: sınıf başına en yükseği al.
                for k in 1..SEG_CLASSES {
                    c[k] = c[k].max(l1.acc[i][k]);
                }
            }
            let coarse_sh = (c[C_HAIR] + c[C_BODY] + c[C_FACE]).min(1.0);
            // İnce düzey yalnızca kaba düzeyin cilt/saç bulamadığı yerleri doldurur
            // (büyük bir yüzün içinden kesilmiş karo yanıltıcı olabilir).
            let f = &l2.acc[i];
            let fine_fg = f[C_HAIR] + f[C_BODY] + f[C_FACE];
            let conf = smoothstep(0.5, 0.85, fine_fg) * (1.0 - smoothstep(0.25, 0.6, coarse_sh));
            hair[i] = (c[C_HAIR] + conf * f[C_HAIR]).min(1.0);
            face[i] = (c[C_FACE] + conf * f[C_FACE]).min(1.0);
            body[i] = (c[C_BODY] + conf * f[C_BODY]).min(1.0);
            let sh = (hair[i] + face[i] + body[i]).min(1.0);
            cloth[i] = (c[C_CLOTH].max(f[C_CLOTH] * 0.9) * (1.0 - sh)).clamp(0.0, 1.0);
        }

        // Kenarları görselin kendi kenarlarına oturt.
        let guide = a.luma();
        let r = (long / 160).max(3);
        let refine = |d: Vec<f32>| -> Plane {
            let p = Plane { w, h, d };
            let g = guided(&guide, &p, r, 2e-3);
            g.map(|v| smoothstep(0.1, 0.9, v))
        };
        let (hair, face) = rayon::join(|| refine(hair), || refine(face));
        let (body, cloth) = rayon::join(|| refine(body), || refine(cloth));

        let faces = find_faces(&face);
        Ok(Masks { w, h, hair, face, body, cloth, faces })
    }
}

#[inline]
fn sample_rgb(a: &Rgb, x: f32, y: f32) -> [f32; 3] {
    let x = x.clamp(0.0, (a.w - 1) as f32);
    let y = y.clamp(0.0, (a.h - 1) as f32);
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1).min(a.w - 1);
    let y1 = (y0 + 1).min(a.h - 1);
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let p00 = a.d[y0 * a.w + x0];
    let p01 = a.d[y0 * a.w + x1];
    let p10 = a.d[y1 * a.w + x0];
    let p11 = a.d[y1 * a.w + x1];
    let mut o = [0f32; 3];
    for c in 0..3 {
        o[c] = (p00[c] * (1.0 - fx) + p01[c] * fx) * (1.0 - fy) + (p10[c] * (1.0 - fx) + p11[c] * fx) * fy;
    }
    o
}

/// Karo birleştirme ağırlığı: karo kenarına doğru azalır; görselin gerçek kenarında azalmaz.
#[inline]
fn window(i: usize, n: usize, at_start: bool, at_end: bool) -> f32 {
    let t = (i as f32 + 0.5) / n as f32;
    let margin = 0.25;
    let mut w = 1.0f32;
    if t < margin && !at_start {
        w = w.min(t / margin);
    }
    if t > 1.0 - margin && !at_end {
        w = w.min((1.0 - t) / margin);
    }
    0.02 + 0.98 * w * w * (3.0 - 2.0 * w)
}

/// Yüz cildi maskesindeki bağlı bölgelerden yüz kutuları çıkarır.
fn find_faces(face: &Plane) -> Vec<FaceBox> {
    let (w, h) = (face.w, face.h);
    let mut seen = vec![false; w * h];
    let mut out = vec![];
    let min_px = ((w * h) as f32 * 0.0006) as usize;
    let mut stack: Vec<usize> = vec![];
    for start in 0..w * h {
        if seen[start] || face.d[start] < 0.5 {
            continue;
        }
        let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0usize, 0usize);
        let mut count = 0usize;
        let mut conf = 0f32;
        stack.push(start);
        seen[start] = true;
        while let Some(i) = stack.pop() {
            let (x, y) = (i % w, i / w);
            count += 1;
            conf += face.d[i];
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
            let mut push = |j: usize| {
                if !seen[j] && face.d[j] >= 0.5 {
                    seen[j] = true;
                    stack.push(j);
                }
            };
            if x > 0 {
                push(i - 1);
            }
            if x + 1 < w {
                push(i + 1);
            }
            if y > 0 {
                push(i - w);
            }
            if y + 1 < h {
                push(i + w);
            }
        }
        let bw = x1 + 1 - x0;
        let bh = y1 + 1 - y0;
        // Çok ince/uzun bölgeler yüz değildir.
        let aspect = bw as f32 / bh as f32;
        // Güveni düşük, soluk bölgeler yüz sayılmaz.
        let mean_conf = conf / count.max(1) as f32;
        if count >= min_px.max(64) && (0.35..=2.2).contains(&aspect) && mean_conf > 0.78 {
            out.push(FaceBox {
                x0: x0 as f32 / w as f32,
                y0: y0 as f32 / h as f32,
                x1: (x1 + 1) as f32 / w as f32,
                y1: (y1 + 1) as f32 / h as f32,
                area: count as f32 / (w * h) as f32,
            });
        }
    }
    out.sort_by(|a, b| b.area.partial_cmp(&a.area).unwrap());
    out.truncate(24);
    out
}
