//! Yeniden üretim aktarımı: ciltte ve saçta modelin çizdiği doku, kaynağın dokusunun yerine geçer.
//!
//! AI görsellerindeki "HDR" izlenimi ciltte ve saçta ince ve orta ölçekli yapıdan gelir:
//! kabartma gibi duran gözenek ağı, çıtır mikro kontrast, tel tel parlayan saç. Bunu ton
//! eğrisiyle bastırmak kareyi soldurur. Burada tersine, parlaklık bantlara ayrılır ve insan
//! bölgelerinde ince/orta bantlar modelin yeniden çizdiğiyle değiştirilir; geniş ölçekli
//! aydınlatma, renk ve biçim kaynaktan olduğu gibi kalır. Böylece ton aralığı değişmez.
//!
//! Kimlik için dört koruma vardır:
//! - kaynağa özgü belirgin ayrıntı (yara izi, gözyaşı damlası, kirpik, parıltı) korunur;
//! - modelin biçim değiştirdiği yerlerde (kaymış kenar, silinmiş çizgi) aktarım kısılır;
//! - modelin eklediği aykırı benekler (çil, leke) çevresindeki dokunun düzeyine indirilir;
//! - modelin ciltte uydurduğu çizgiler (kaynakta olmayan çatlak, kırışık) alınmaz.

use crate::filters::{gauss_blur, smoothstep};
use crate::img::{Plane, Rgb};
use crate::seg::{FaceBox, Masks};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TextureParams {
    /// Ciltte yeniden üretilen dokunun payı, 0..1 (1: cilt dokusu bütünüyle modelden).
    pub skin: f32,
    /// Saçta yeniden üretilen dokunun payı, 0..1.
    pub hair: f32,
    /// Kıyafet ve arka planda ince dokunun payı, 0..1 (yalnızca en ince bant).
    pub rest: f32,
    /// Kimlik kilidi, 0..1. Yüksekse modelden yalnızca ince ayrıntı alınır ve korumalar
    /// sıkıdır; düşükse daha iri yapılar da (ince kırışık, saç tutamı) modelden gelir.
    pub identity_lock: f32,
}

impl Default for TextureParams {
    fn default() -> Self {
        Self { skin: 1.0, hair: 1.0, rest: 0.4, identity_lock: 0.5 }
    }
}

/// Bant sınırları (piksel): ince < 2.5 < orta < 7 < iri < 18.
pub const SIGMAS: [f32; 3] = [2.5, 7.0, 18.0];

/// Model çıktısı ile model girdisinden bir kez hesaplanan katmanlar. Kaydırıcılar bunları
/// yeniden hesaplatmaz; yalnızca ağırlıklar değişir.
pub struct Regen {
    pub w: usize,
    pub h: usize,
    /// Parlaklık bantlarında (ince, orta, iri) model − kaynak farkı. Modelin bandı aykırı
    /// beneklere karşı yerel düzeyine sınırlanmıştır.
    pub d: [Plane; 3],
    /// İnce renk ayrıntısında model − kaynak farkı.
    pub dc: Rgb,
    /// Kaynağın belirgin çizgileri (yönlü, güçlü ince yapı).
    pub lines: Plane,
    /// Kaynağa özgü, çevresine göre aykırı güçte ince ayrıntı (damla, parıltı, kar tanesi).
    pub salient: Plane,
    /// Modelin iri ölçekte kaynaktan saptığı yerler.
    pub drift: Plane,
    /// Sınırlamanın modelin bandından kestiği kısım (ince, orta). Saçta geri eklenir:
    /// parlayan tek bir tel leke değildir.
    pub x: [Plane; 2],
    /// Modelin çizdiği, kaynakta karşılığı olmayan belirgin çizgiler (uydurma çatlak, kırışık).
    pub invented: Plane,
    /// İnce bandın yerel enerjisi, 1/4 çözünürlükte: kaynak, model (sınırlı), model (ham).
    pub e: [Plane; 3],
}

/// Enerji haritalarının küçültme oranı.
const E_DIV: usize = 4;
/// Enerji ölçümünün penceresi (piksel).
const E_SIGMA: f32 = 6.0;

fn sub(a: &Plane, b: &Plane) -> Plane {
    a.zip(b, |x, y| x - y)
}

/// Bandı, kendi yerel düzeyinin `k` katında yumuşakça sınırlar (aykırı benekleri bastırır).
fn tame(b: &Plane, k: f32, sigma: f32) -> Plane {
    let sq = b.map(|v| v * v);
    let ms = gauss_blur(&sq, sigma);
    Plane {
        w: b.w,
        h: b.h,
        d: b.d
            .par_iter()
            .zip(ms.d.par_iter())
            .map(|(v, m)| {
                let lim = k * (m.max(0.0).sqrt() + 1e-4);
                lim * (v / lim).tanh()
            })
            .collect(),
    }
}

fn bands(y: &Plane) -> ([Plane; 3], Plane) {
    let lp: Vec<Plane> = SIGMAS.par_iter().map(|s| gauss_blur(y, *s)).collect();
    let b0 = sub(y, &lp[0]);
    let b1 = sub(&lp[0], &lp[1]);
    let b2 = sub(&lp[1], &lp[2]);
    ([b0, b1, b2], lp[2].clone())
}

/// 3×3 en büyük değer süzgeci.
fn dilate3(p: &Plane) -> Plane {
    let (w, h) = (p.w, p.h);
    let mut out = Plane::new(w, h, 0.0);
    out.d.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let y0 = y.saturating_sub(1);
        let y1 = (y + 1).min(h - 1);
        for (x, o) in row.iter_mut().enumerate() {
            let x0 = x.saturating_sub(1);
            let x1 = (x + 1).min(w - 1);
            let mut m = 0f32;
            for yy in y0..=y1 {
                for xx in x0..=x1 {
                    m = m.max(p.d[yy * w + xx]);
                }
            }
            *o = m;
        }
    });
    out
}

/// Yapı tensöründen (tutarlılık, ince yapının genliği). Tutarlılık 1'e yakınsa yapı tek yönlüdür.
fn coherence_amp(y: &Plane, f: &Plane) -> (Plane, Plane) {
    let (w, h) = (y.w, y.h);
    let ysm = gauss_blur(y, 1.0);
    let mut gx = Plane::new(w, h, 0.0);
    let mut gy = Plane::new(w, h, 0.0);
    gx.d.par_chunks_mut(w).zip(gy.d.par_chunks_mut(w)).enumerate().for_each(|(y, (rx, ry))| {
        let ym = y.saturating_sub(1);
        let yp = (y + 1).min(h - 1);
        for x in 0..w {
            let xm = x.saturating_sub(1);
            let xp = (x + 1).min(w - 1);
            rx[x] = (ysm.d[y * w + xp] - ysm.d[y * w + xm]) * 4.0;
            ry[x] = (ysm.d[yp * w + x] - ysm.d[ym * w + x]) * 4.0;
        }
    });
    let jxx = gauss_blur(&gx.zip(&gx, |a, b| a * b), 3.0);
    let jyy = gauss_blur(&gy.zip(&gy, |a, b| a * b), 3.0);
    let jxy = gauss_blur(&gx.zip(&gy, |a, b| a * b), 3.0);
    let amp = gauss_blur(&f.map(|v| v.abs()), 1.6);
    let mut coh = Plane::new(w, h, 0.0);
    coh.d.par_iter_mut().enumerate().for_each(|(i, o)| {
        let tr = jxx.d[i] + jyy.d[i];
        let det = (((jxx.d[i] - jyy.d[i]) * 0.5).powi(2) + jxy.d[i] * jxy.d[i]).sqrt();
        *o = 2.0 * det / (tr + 1e-8);
    });
    (coh, amp)
}

pub fn extract_regen(model_in: &Rgb, model_out: &Rgb) -> Regen {
    assert_eq!((model_in.w, model_in.h), (model_out.w, model_out.h));
    let (w, h) = (model_in.w, model_in.h);
    let (ys, yg) = rayon::join(|| model_in.luma(), || model_out.luma());
    let ((bs, _), (bg, _)) = rayon::join(|| bands(&ys), || bands(&yg));

    // Bant farkları: modelin bandı aykırı beneklere karşı sınırlanır.
    let tame_sigma = [10.0f32, 14.0, 24.0];
    let tamed: Vec<Plane> = (0..3).into_par_iter().map(|i| tame(&bg[i], 2.6, tame_sigma[i])).collect();
    let d: [Plane; 3] = [sub(&tamed[0], &bs[0]), sub(&tamed[1], &bs[1]), sub(&tamed[2], &bs[2])];
    let x: [Plane; 2] = [sub(&bg[0], &tamed[0]), sub(&bg[1], &tamed[1])];

    // İnce bandın yerel enerjisi: aktarım sonunda dokunun gücü buna göre dengelenir.
    let (qw, qh) = ((w / E_DIV).max(1), (h / E_DIV).max(1));
    let energy = |b: &Plane| gauss_blur(&b.map(|v| v * v), E_SIGMA).resize(qw, qh);
    let e: [Plane; 3] = [energy(&bs[0]), energy(&tamed[0]), energy(&bg[0])];

    // İnce renk ayrıntısı (yalnızca 3 pikselin altı: renk lekeleri ve çiller geçmez).
    let chroma_fine = |im: &Rgb, y: &Plane, c: usize| -> Plane {
        let ch = Plane { w, h, d: im.d.par_iter().zip(y.d.par_iter()).map(|(p, yv)| p[c] - yv).collect() };
        let lp = gauss_blur(&ch, 3.0);
        sub(&ch, &lp)
    };
    let dcp: Vec<Plane> = (0..3)
        .into_par_iter()
        .map(|c| {
            let (a, b) = rayon::join(|| chroma_fine(model_in, &ys, c), || chroma_fine(model_out, &yg, c));
            b.zip(&a, |g, s| {
                let v = g - s;
                0.05 * (v / 0.05).tanh()
            })
        })
        .collect();
    let dc = Rgb::from_planes(&dcp[0], &dcp[1], &dcp[2]);

    // Kaynağın ve modelin ince yapısı (7 pikselin altı).
    let f = bs[0].zip(&bs[1], |a, b| a + b);
    let fg = bg[0].zip(&bg[1], |a, b| a + b);
    let ((coh_s, amp_s), (coh_g, amp_g)) = rayon::join(|| coherence_amp(&ys, &f), || coherence_amp(&yg, &fg));

    // 1) Kaynağın yönlü çizgileri: tutarlılığı yüksek, genliği güçlü.
    let lines = coh_s.zip(&amp_s, |c, a| smoothstep(0.035, 0.09, a) * smoothstep(0.45, 0.8, c));
    let lines = gauss_blur(&lines, 1.2).map(|v| (v * 1.3).min(1.0));

    // 2) Aykırı ince ayrıntı: genliği, çevresindeki dokunun düzeyinin belirgin üstünde.
    //    Her yerde aynı yoğunlukta olan gözenek ağı aykırı değildir; o yüzden korunmaz.
    let rms = gauss_blur(&f.map(|v| v * v), 16.0);
    let amp2 = gauss_blur(&f.map(|v| v.abs()), 1.0);
    let mut sal = Plane::new(w, h, 0.0);
    sal.d.par_iter_mut().enumerate().for_each(|(i, o)| {
        let r = rms.d[i].max(0.0).sqrt() + 0.004;
        *o = smoothstep(1.9, 3.0, amp2.d[i] / r) * smoothstep(0.02, 0.05, amp2.d[i]);
    });
    let salient = gauss_blur(&dilate3(&sal), 1.0).map(|v| (v * 1.2).min(1.0));

    // 3) Sapma: iri bantta model ile kaynak aynı olmalıdır.
    let diff = bg[2].zip(&bs[2], |a, b| (a - b).abs());
    let drift = gauss_blur(&diff, 8.0).map(|v| smoothstep(0.02, 0.055, v));

    // 4) Uydurma çizgi: modelde belirgin bir çizgi var, kaynakta o civarda çizgi yok.
    //    Kaynak tarafı bilerek cömert ölçülür (düşük eşik, geniş çevre): kaynağın kendi
    //    çizgisini biraz kaydırarak yeniden çizen model cezalandırılmaz.
    let near_src = gauss_blur(&coh_s.zip(&amp_s, |c, a| smoothstep(0.018, 0.04, a) * smoothstep(0.3, 0.65, c)), 3.0).map(|v| (v * 2.0).min(1.0));
    let model_line = coh_g.zip(&amp_g, |c, a| smoothstep(0.018, 0.04, a) * smoothstep(0.6, 0.88, c));
    let invented = gauss_blur(&model_line.zip(&near_src, |g, s| g * (1.0 - s)), 1.2).map(|v| (v * 1.3).min(1.0));

    Regen { w, h, d, dc, lines, salient, drift, x, invented, e }
}

/// Piksel başına bant kesim ölçeği (piksel): yüz ne kadar büyükse o kadar iri yapı modelden
/// alınabilir. Küçük yüzlerde birkaç piksellik yapı bile yüz hattıdır, orada yalnızca ince bant.
pub fn cutoff_map(w: usize, h: usize, faces: &[FaceBox], lock: f32) -> Plane {
    let lock = lock.clamp(0.0, 1.0);
    let k = 0.036 + (0.009 - 0.036) * lock;
    let (lw, lh) = ((w / 8).max(4), (h / 8).max(4));
    let face_px = |f: &FaceBox| ((f.x1 - f.x0) * w as f32).max((f.y1 - f.y0) * h as f32);
    let biggest = faces.iter().map(face_px).fold(0.0f32, f32::max);
    // Yüzlerden uzak bölgeler (omuz, kol): en büyük yüzün yarı ölçeği; yüz yoksa kare boyuna göre.
    let base = if biggest > 0.0 { biggest * k * 0.5 } else { (w.max(h) as f32 / 260.0) * (1.4 - lock) };
    let mut m = Plane::new(lw, lh, base);
    for f in faces {
        let fs = face_px(f);
        let c = fs * k;
        // Saç ve boyun da yüzün ölçeğini kullanır: kutu her yöne genişletilir.
        let (fw, fh) = (f.x1 - f.x0, f.y1 - f.y0);
        let x0 = (((f.x0 - 0.7 * fw) * lw as f32).floor().max(0.0)) as usize;
        let x1 = (((f.x1 + 0.7 * fw) * lw as f32).ceil() as usize).min(lw);
        let y0 = (((f.y0 - 0.8 * fh) * lh as f32).floor().max(0.0)) as usize;
        let y1 = (((f.y1 + 0.9 * fh) * lh as f32).ceil() as usize).min(lh);
        for y in y0..y1 {
            for x in x0..x1 {
                let v = &mut m.d[y * lw + x];
                // Üst üste binen yüzlerde küçük olan belirleyicidir (daha güvenli).
                *v = if *v == base { c } else { v.min(c) };
            }
        }
    }
    let m = gauss_blur(&m, 1.5);
    let mut out = Plane::new(w, h, 0.0);
    let fx = lw as f32 / w as f32;
    let fy = lh as f32 / h as f32;
    out.d.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let sy = (y as f32 + 0.5) * fy - 0.5;
        for (x, o) in row.iter_mut().enumerate() {
            *o = m.sample((x as f32 + 0.5) * fx - 0.5, sy);
        }
    });
    out
}

/// Yeniden üretilen dokuyu `base` üstüne uygular. `masks` görselle aynı çözünürlükte olmalıdır.
pub fn apply_regen(base: &Rgb, r: &Regen, masks: &Masks, p: &TextureParams) -> Rgb {
    assert_eq!((base.w, base.h), (r.w, r.h));
    if p.skin <= 0.0 && p.hair <= 0.0 && p.rest <= 0.0 {
        return base.clone();
    }
    let (w, h) = (base.w, base.h);
    let lock = p.identity_lock.clamp(0.0, 1.0);
    let cut = cutoff_map(w, h, &masks.faces, lock);
    let k_prot = 0.55 + 0.45 * lock;
    let k_drift = 0.5 + 0.4 * lock;
    let regions = |i: usize| -> (f32, f32, f32) {
        let skin = (masks.face.d[i] + masks.body.d[i]).min(1.0);
        let hair = masks.hair.d[i].min(1.0 - skin).max(0.0);
        (skin, hair, (1.0 - skin - hair).max(0.0))
    };
    let mut out = Rgb::new(w, h);
    // İnsan bölgelerinde ince bandın karışım ağırlığı; ikinci geçişte doku gücü için kullanılır.
    let mut mix = Plane::new(w, h, 0.0);
    out.d.par_iter_mut().zip(mix.d.par_iter_mut()).enumerate().for_each(|(i, (o, m))| {
        let (skin, hair, rest) = regions(i);
        let wt = skin * p.skin + hair * p.hair + rest * p.rest;
        let b = base.d[i];
        if wt <= 0.0 {
            *o = b;
            return;
        }
        // Korumalar. Saçta teller zaten çizgidir; orada yalnızca aykırı parıltılar korunur.
        let sal = r.salient.d[i];
        let prot = (r.lines.d[i] * (1.0 - hair)).max(sal * (1.0 - hair) + sal * smoothstep(0.5, 0.9, sal) * hair);
        let wl = wt * (1.0 - k_prot * prot.min(1.0)) * (1.0 - k_drift * r.drift.d[i]) * (1.0 - k_prot * r.invented.d[i] * (1.0 - hair));
        let person = (skin + hair).min(1.0);
        let c = cut.d[i];
        let w1 = wl;
        let w2 = wl * person * smoothstep(3.5, 8.0, c);
        let w3 = wl * person * smoothstep(9.0, 20.0, c);
        // Saçta sınırlamanın kestiği parlak teller geri gelir.
        let dy = w1 * (r.d[0].d[i] + hair * r.x[0].d[i]) + w2 * (r.d[1].d[i] + hair * r.x[1].d[i]) + w3 * r.d[2].d[i];
        let wc = wl * person * 0.8;
        let dc = r.dc.d[i];
        for k in 0..3 {
            o[k] = (b[k] + dy + wc * dc[k]).clamp(0.0, 1.0);
        }
        *m = wl;
    });

    // Doku gücü. İki ayrı doku karıştırıldığında (kaynağınki ile modelinki) genlik ikisinin de
    // altına düşer ve cilt ile saç bulanık görünür. İnce bandın yerel gücü, karışım oranına
    // göre kaynağınki ile modelinki arasında olması gereken düzeye çıkarılır. Yalnızca
    // yükseltir (en çok √2 kat: bağımsız iki dokunun yarı yarıya karışımındaki kayıp) ve yalnızca insan bölgelerinde; kenar keskinleştirmesi değildir.
    let lo = out.luma();
    let fo = sub(&lo, &gauss_blur(&lo, SIGMAS[0]));
    let eo = gauss_blur(&fo.map(|v| v * v), E_SIGMA);
    let (qfx, qfy) = (r.e[0].w as f32 / w as f32, r.e[0].h as f32 / h as f32);
    out.d.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let sy = (y as f32 + 0.5) * qfy - 0.5;
        for (x, o) in row.iter_mut().enumerate() {
            let i = y * w + x;
            let (skin, hair, _) = regions(i);
            let person = (skin + hair).min(1.0);
            let wl = mix.d[i];
            if person <= 0.0 || wl <= 0.0 {
                continue;
            }
            let sx = (x as f32 + 0.5) * qfx - 0.5;
            let amp = |k: usize| r.e[k].sample(sx, sy).max(0.0).sqrt();
            let a_src = amp(0);
            let a_tamed = amp(1);
            let a_model = a_tamed + hair * (amp(2) - a_tamed);
            let target = a_src + wl.min(1.0) * (a_model - a_src);
            let g = (target / (eo.d[i].max(0.0).sqrt() + 1e-4)).clamp(1.0, 1.42);
            let add = (g - 1.0) * person * fo.d[i];
            if add != 0.0 {
                for v in o.iter_mut() {
                    *v = (*v + add).clamp(0.0, 1.0);
                }
            }
        }
    });
    out
}

/// Tanı için: korunan bölgelerin haritası (çizgi kırmızı, aykırı ayrıntı yeşil, sapma mavi,
/// modelin uydurduğu çizgi beyaz).
pub fn protection_preview(r: &Regen) -> Rgb {
    Rgb {
        w: r.w,
        h: r.h,
        d: (0..r.w * r.h)
            .into_par_iter()
            .map(|i| {
                let v = r.invented.d[i];
                [r.lines.d[i].max(v), r.salient.d[i].max(v), r.drift.d[i].max(v)]
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(w: usize, h: usize, seed: u32, amp: f32) -> Plane {
        let mut s = seed;
        Plane {
            w,
            h,
            d: (0..w * h)
                .map(|_| {
                    s ^= s << 13;
                    s ^= s >> 17;
                    s ^= s << 5;
                    ((s as f32 / u32::MAX as f32) - 0.5) * amp
                })
                .collect(),
        }
    }

    /// Geniş ölçekli ton (aydınlatma, renk) kaynaktan gelir: model kareyi karartsa ya da
    /// soldursa bile sonucun düşük frekansı kaynakla aynı kalmalıdır.
    #[test]
    fn low_frequencies_come_from_source() {
        let (w, h) = (320usize, 320usize);
        let grad = |x: usize, y: usize| 0.15 + 0.6 * (x as f32 / w as f32) * (0.4 + 0.6 * y as f32 / h as f32);
        let ns = noise(w, h, 7, 0.10);
        let ng = noise(w, h, 99, 0.05);
        let mut src = Rgb::new(w, h);
        let mut gen = Rgb::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                let v = grad(x, y);
                src.d[i] = [v + ns.d[i], v * 0.8 + ns.d[i], v * 0.7 + ns.d[i]];
                // Model: soluk ve gri (kontrastı düşük, siyahı kalkmış) + kendi dokusu.
                let f = 0.25 + v * 0.5;
                gen.d[i] = [f + ng.d[i], f + ng.d[i], f + ng.d[i]];
            }
        }
        let mut masks = Masks::empty(w, h);
        masks.face = Plane::new(w, h, 1.0);
        masks.faces = vec![FaceBox { x0: 0.0, y0: 0.0, x1: 1.0, y1: 1.0, area: 1.0 }];
        let r = extract_regen(&src, &gen);
        let out = apply_regen(&src, &r, &masks, &TextureParams { skin: 1.0, hair: 1.0, rest: 1.0, identity_lock: 0.0 });
        let lp = |im: &Rgb, c: usize| gauss_blur(&im.channel(c), 24.0);
        let mut worst = 0f32;
        for c in 0..3 {
            let (a, b) = (lp(&src, c), lp(&out, c));
            for y in 60..h - 60 {
                for x in 60..w - 60 {
                    worst = worst.max((a.d[y * w + x] - b.d[y * w + x]).abs());
                }
            }
        }
        assert!(worst < 0.012, "düşük frekans kaydı: {worst}");
        // Doku ise modelden gelmeli: ince bandın genliği kaynağınkinden modelinkine inmeli.
        let fine = |im: &Rgb| {
            let y = im.luma();
            let b = sub(&y, &gauss_blur(&y, 2.5));
            (b.d.iter().map(|v| (v * v) as f64).sum::<f64>() / b.d.len() as f64).sqrt() as f32
        };
        let (fs, fg, fo) = (fine(&src), fine(&gen), fine(&out));
        assert!((fo - fg).abs() < (fo - fs).abs(), "ince doku modelden gelmedi: kaynak {fs} model {fg} sonuç {fo}");
    }

    /// Modelin düz cilde çizdiği, kaynakta olmayan çizgi sonuca belirgin biçimde geçmez.
    #[test]
    fn invented_line_is_rejected() {
        let (w, h) = (256usize, 256usize);
        let ns = noise(w, h, 5, 0.04);
        let ng = noise(w, h, 77, 0.04);
        let mut src = Rgb::new(w, h);
        let mut gen = Rgb::new(w, h);
        for i in 0..w * h {
            src.d[i] = [0.5 + ns.d[i]; 3];
            gen.d[i] = [0.5 + ng.d[i]; 3];
        }
        for x in 50..210 {
            for dy in 0..2 {
                gen.d[(128 + dy) * w + x] = [0.30; 3];
            }
        }
        let mut masks = Masks::empty(w, h);
        masks.face = Plane::new(w, h, 1.0);
        masks.faces = vec![FaceBox { x0: 0.0, y0: 0.0, x1: 1.0, y1: 1.0, area: 1.0 }];
        let r = extract_regen(&src, &gen);
        let out = apply_regen(&src, &r, &masks, &TextureParams { skin: 1.0, hair: 1.0, rest: 1.0, identity_lock: 0.5 });
        let row_mean = |im: &Rgb, y: usize| (80..180).map(|x| im.d[y * w + x][0]).sum::<f32>() / 100.0;
        let dip_model = 0.5 - row_mean(&gen, 128);
        let dip_out = 0.5 - row_mean(&out, 128);
        assert!(dip_out < dip_model * 0.45, "uydurma çizgi geçti: model {dip_model} sonuç {dip_out}");
    }

    /// Kaynağın ve modelin dokusu karışınca genlik düşmemeli: sonuçtaki ince doku, karışım
    /// oranına göre ikisinin arasında olması gereken düzeyin altında kalmaz.
    #[test]
    fn texture_strength_is_kept_when_mixing() {
        let (w, h) = (256usize, 256usize);
        let ns = noise(w, h, 11, 0.08);
        let ng = noise(w, h, 123, 0.08);
        let mut src = Rgb::new(w, h);
        let mut gen = Rgb::new(w, h);
        for i in 0..w * h {
            src.d[i] = [0.5 + ns.d[i]; 3];
            gen.d[i] = [0.5 + ng.d[i]; 3];
        }
        let mut masks = Masks::empty(w, h);
        masks.face = Plane::new(w, h, 1.0);
        masks.faces = vec![FaceBox { x0: 0.0, y0: 0.0, x1: 1.0, y1: 1.0, area: 1.0 }];
        let r = extract_regen(&src, &gen);
        let out = apply_regen(&src, &r, &masks, &TextureParams { skin: 0.5, hair: 0.5, rest: 0.5, identity_lock: 0.0 });
        let fine = |im: &Rgb| {
            let y = im.luma();
            let b = sub(&y, &gauss_blur(&y, 2.5));
            let mut s = 0f64;
            let mut n = 0f64;
            for yy in 40..h - 40 {
                for xx in 40..w - 40 {
                    let v = b.d[yy * w + xx] as f64;
                    s += v * v;
                    n += 1.0;
                }
            }
            (s / n).sqrt() as f32
        };
        let (fs, fo) = (fine(&src), fine(&out));
        // Düzeltme olmasa bağımsız iki dokunun yarı yarıya karışımı genliği ~0,71'e indirir.
        assert!(fo > fs * 0.9, "doku zayıfladı: kaynak {fs} sonuç {fo}");
        assert!(fo < fs * 1.1, "doku aşırı güçlendi: kaynak {fs} sonuç {fo}");
    }

    /// Kaynaktaki tek başına duran belirgin ayrıntı (parıltı, yara) model silse de korunur.
    #[test]
    fn salient_source_detail_is_kept() {
        let (w, h) = (256usize, 256usize);
        let ns = noise(w, h, 3, 0.03);
        let mut src = Rgb::new(w, h);
        let mut gen = Rgb::new(w, h);
        for i in 0..w * h {
            src.d[i] = [0.4 + ns.d[i]; 3];
            gen.d[i] = [0.4; 3];
        }
        // Kaynakta parlak bir nokta ve ince bir çizgi.
        for dy in 0..3 {
            for dx in 0..3 {
                src.d[(100 + dy) * w + 120 + dx] = [0.95; 3];
            }
        }
        for x in 40..200 {
            src.d[180 * w + x] = [0.08; 3];
            src.d[181 * w + x] = [0.08; 3];
        }
        let mut masks = Masks::empty(w, h);
        masks.face = Plane::new(w, h, 1.0);
        masks.faces = vec![FaceBox { x0: 0.0, y0: 0.0, x1: 1.0, y1: 1.0, area: 1.0 }];
        let r = extract_regen(&src, &gen);
        let out = apply_regen(&src, &r, &masks, &TextureParams { skin: 1.0, hair: 1.0, rest: 1.0, identity_lock: 0.6 });
        assert!(out.d[101 * w + 121][0] > 0.75, "parıltı silindi: {}", out.d[101 * w + 121][0]);
        assert!(out.d[180 * w + 120][0] < 0.22, "çizgi silindi: {}", out.d[180 * w + 120][0]);
        // Düz cilt ise modelin (burada pürüzsüz) dokusuna yaklaşmalı.
        let var = |im: &Rgb| {
            let mut s = 0f64;
            let mut n = 0f64;
            for y in 20..80 {
                for x in 20..80 {
                    let v = (im.d[y * w + x][0] - 0.4) as f64;
                    s += v * v;
                    n += 1.0;
                }
            }
            (s / n).sqrt()
        };
        assert!(var(&out) < var(&src) * 0.5, "cilt dokusu değişmedi: {} → {}", var(&src), var(&out));
    }
}
