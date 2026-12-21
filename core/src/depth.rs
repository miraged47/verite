//! Bit derinliğini genişletme.
//!
//! 8 bitlik bir görselde her kanal 256 basamaktan birini alır. Yumuşak geçişlerde (gökyüzü,
//! karanlık fon, yanak) bu basamaklar düz şeritler hâlinde durur ve sonraki her ton eğrisi
//! onları belirginleştirir. Burada her piksel, kendi basamağının içinde kalmak şartıyla
//! komşularına göre yeniden konumlanır: düz bölgelerde gerçek eğim geri gelir, doku ve
//! kenarlar yerinde kalır.
//!
//! Kayıpsızdır: sonuç yeniden 8 bite yuvarlanınca kaynağın kendisi birebir geri gelir. En çok
//! yarım basamak (1/510) oynatılır; bilgi silinmez, yalnızca basamakların arası doldurulur.

use crate::filters::{gauss_blur, smoothstep};
use crate::img::{Plane, Rgb};
use rayon::prelude::*;

/// Düzlük ölçeğinin kademeleri (piksel). Geniş kademe ancak bölge o genişlikte düzse kullanılır.
const SCALES: [f32; 6] = [1.0, 2.0, 4.0, 8.0, 16.0, 32.0];

fn expand_plane(v: &Plane, q: f32) -> Plane {
    let mut x = v.clone();
    for s in SCALES {
        let b = gauss_blur(v, s);
        // Yerel ortalamadan sapma: doğrusal eğimde sıfıra yakındır, dokuda basamaktan büyüktür.
        let dev2 = gauss_blur(&v.zip(&b, |a, m| (a - m) * (a - m)), s);
        x.d.par_iter_mut().enumerate().for_each(|(i, o)| {
            let dev = dev2.d[i].max(0.0).sqrt();
            let flat = smoothstep(0.85 * q, 0.45 * q, dev);
            *o += (b.d[i] - *o) * flat;
        });
    }
    let half = 0.49 * q;
    x.d.par_iter_mut().zip(v.d.par_iter()).for_each(|(o, s)| *o = o.clamp(s - half, s + half).clamp(0.0, 1.0));
    x
}

/// `bits` bitlik kaynağın basamaklarını genişletir. 8 bitten derin kaynaklar olduğu gibi döner.
pub fn expand(src: &Rgb, bits: u32) -> Rgb {
    if bits == 0 || bits > 8 || src.w < 4 || src.h < 4 {
        return src.clone();
    }
    let q = 1.0 / ((1u32 << bits) - 1) as f32;
    let ch: Vec<Plane> = (0..3).into_par_iter().map(|c| expand_plane(&src.channel(c), q)).collect();
    Rgb::from_planes(&ch[0], &ch[1], &ch[2])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q8(v: f32) -> f32 {
        (v * 255.0).round() / 255.0
    }

    /// Yeniden 8 bite yuvarlanınca kaynak birebir geri gelir; bantlı eğim gerçeğine yaklaşır;
    /// dokulu bölge yerinde kalır.
    #[test]
    fn expansion_is_lossless_and_removes_banding() {
        let (w, h) = (512usize, 96usize);
        let mut src = Rgb::new(w, h);
        let mut truth = vec![0f32; w * h];
        let mut s = 12345u32;
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                let t = if y < 64 {
                    // Koyu, yavaş bir eğim: 8 bitte ~20 piksellik şeritler.
                    0.06 + 0.09 * (x as f32 / w as f32)
                } else {
                    // Dokulu bölge: basamaktan büyük ince ayrıntı.
                    s ^= s << 13;
                    s ^= s >> 17;
                    s ^= s << 5;
                    0.4 + 0.03 * ((s as f32 / u32::MAX as f32) - 0.5)
                };
                truth[i] = t;
                src.d[i] = [q8(t); 3];
            }
        }
        let out = expand(&src, 8);
        for i in 0..w * h {
            for c in 0..3 {
                assert_eq!((out.d[i][c] * 255.0).round(), (src.d[i][c] * 255.0).round(), "8 bite dönüş bozuldu: piksel {i}");
            }
        }
        let err = |im: &Rgb| {
            let mut e = 0f64;
            let mut n = 0f64;
            for y in 8..56 {
                for x in 40..w - 40 {
                    e += (im.d[y * w + x][1] - truth[y * w + x]).abs() as f64;
                    n += 1.0;
                }
            }
            e / n
        };
        let (e_src, e_out) = (err(&src), err(&out));
        assert!(e_out < e_src * 0.35, "bantlanma azalmadı: önce {e_src:.6} sonra {e_out:.6}");
        // Dokulu bölgede ince ayrıntının genliği korunur.
        let amp = |im: &Rgb| {
            let mut e = 0f64;
            for y in 70..90 {
                for x in 1..w {
                    e += (im.d[y * w + x][0] - im.d[y * w + x - 1][0]).abs() as f64;
                }
            }
            e
        };
        assert!(amp(&out) > amp(&src) * 0.9, "doku yumuşadı");
    }
}
