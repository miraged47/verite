use verite_core::img::Rgb;
use verite_core::pipeline::{auto_settings, preset, Document, Generated, Settings};
use std::path::Path;

fn overlay(src: &Rgb, m: &verite_core::seg::Masks) -> Rgb {
    let mut o = src.resize(m.w, m.h);
    for i in 0..o.d.len() {
        let p = &mut o.d[i];
        let cols = [(m.hair.d[i], [0.86, 0.24, 0.24]), (m.face.d[i], [0.24, 0.78, 0.35]), (m.body.d[i], [0.94, 0.78, 0.24]), (m.cloth.d[i], [0.27, 0.43, 0.9])];
        for (a, c) in cols {
            for k in 0..3 {
                p[k] = p[k] * (1.0 - 0.55 * a) + c[k] * 0.55 * a;
            }
        }
    }
    o
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let cmd = args.get(1).map(|s| s.as_str()).unwrap_or("");
    match cmd {
        "seg" => {
            let src = Rgb::load(Path::new(&args[2]))?;
            let s = verite_core::seg::Segmenter::new()?;
            let t = std::time::Instant::now();
            let m = s.segment(&src)?;
            eprintln!("segment {:?}  faces: {}", t.elapsed(), m.faces.len());
            overlay(&src, &m).save_jpeg(Path::new(&args[3]), 88)?;
        }
        // masks <girdi> <önek>: maskeleri tam çözünürlükte gri PNG olarak yazar (deney için)
        "masks" => {
            let src = Rgb::load(Path::new(&args[2]))?;
            let s = verite_core::seg::Segmenter::new()?;
            let m = s.segment(&src)?.resized(src.w, src.h);
            for (name, p) in [("hair", &m.hair), ("face", &m.face), ("body", &m.body), ("cloth", &m.cloth)] {
                let im = Rgb { w: p.w, h: p.h, d: p.d.iter().map(|v| [*v, *v, *v]).collect() };
                im.save_png8_plain(Path::new(&format!("{}_{}.png", args[3], name)))?;
            }
            println!("{}", serde_json::to_string(&m.faces)?);
        }
        // assemble <girdi> <model_out.png> <karo0.png> <karo1.png> ...: dışarıda üretilmiş karo
        // çıktılarının uygulamanın kendi karo planıyla birleştirilmesi (doğrulama için)
        "assemble" => {
            let seg = verite_core::seg::Segmenter::new()?;
            let doc = Document::open(Path::new(&args[2]), &seg)?;
            let s = auto_settings(&doc.stats);
            let req = doc.gen_request(&s);
            let tiles: Vec<_> = req.jobs.iter().map(|j| j.tile).collect();
            anyhow::ensure!(tiles.len() == args.len() - 4, "karo sayısı {} olmalı", tiles.len());
            let parts: Vec<Rgb> = args[4..].iter().map(|p| Rgb::load(Path::new(p))).collect::<anyhow::Result<_>>()?;
            for t in &tiles {
                println!("{:?}", t);
            }
            let out = verite_core::tiles::assemble(doc.src.w, doc.src.h, &tiles, &parts, Some(&req.model_in));
            out.save_png8_plain(Path::new(&args[3]))?;
        }
        "analyze" => {
            let seg = verite_core::seg::Segmenter::new()?;
            let doc = Document::open(Path::new(&args[2]), &seg)?;
            println!("{}", serde_json::to_string_pretty(&doc.stats)?);
            println!("{}", serde_json::to_string_pretty(&auto_settings(&doc.stats))?);
        }
        // render <girdi> <çıktı> [oto|hafif|guclu|ayarlar.json] [model_in.png model_out.png]
        "render" => {
            let seg = verite_core::seg::Segmenter::new()?;
            let t = std::time::Instant::now();
            let mut doc = Document::open(Path::new(&args[2]), &seg)?;
            eprintln!("aç+analiz {:?}", t.elapsed());
            let mode = args.get(4).map(|s| s.as_str()).unwrap_or("oto");
            let s: Settings = match mode {
                "oto" => auto_settings(&doc.stats),
                "hafif" | "guclu" => preset(mode, &doc.stats),
                p if p.ends_with(".hampreset") => verite_core::presets::read(Path::new(p))?.apply(""),
                p => serde_json::from_str(&std::fs::read_to_string(p)?)?,
            };
            if let (Some(a), Some(b)) = (args.get(5), args.get(6)) {
                // "oto": modele giden görüntü, uygulamadaki gibi belgenin kendisinden.
                let mi = if a == "oto" { doc.model_input(&s) } else { Rgb::load(Path::new(a))? };
                let mo = Rgb::load(Path::new(b))?;
                doc.set_generated(Some(Generated::new(mi, mo, s.model.clone(), 0.0)));
            }
            let t = std::time::Instant::now();
            let out = doc.render(&s);
            eprintln!("işle {:?}", t.elapsed());
            let op = Path::new(&args[3]);
            if op.extension().map(|e| e == "jpg").unwrap_or(false) {
                out.save_jpeg(op, 93)?;
            } else if args[3].ends_with("_16.png") {
                out.save_png16(op)?;
            } else {
                out.save_png8(op)?;
            }
        }
        // korumalar <model_in.png> <model_out.png> <çıktı.png>: koruma haritası
        "korumalar" => {
            let mi = Rgb::load(Path::new(&args[2]))?;
            let mo = Rgb::load(Path::new(&args[3]))?;
            let r = verite_core::texture::extract_regen(&mi, &mo);
            verite_core::texture::protection_preview(&r).save_png8_plain(Path::new(&args[4]))?;
        }
        // modelin <girdi> <çıktı.png> [mod]: modele gidecek (ton uygulanmış) görüntü
        "modelin" => {
            let seg = verite_core::seg::Segmenter::new()?;
            let doc = Document::open(Path::new(&args[2]), &seg)?;
            let s = auto_settings(&doc.stats);
            doc.model_input(&s).save_png8_plain(Path::new(&args[3]))?;
            for j in doc.tile_jobs(&s) {
                println!("{:?} | {}", j.tile, &j.prompt[..60.min(j.prompt.len())]);
            }
        }
        "bench" => bench(&args[2])?,
        "worker-check" => {
            let v = verite_core::model::variant(args.get(2).map(|s| s.as_str()).unwrap_or("q8"));
            let cancel = std::sync::atomic::AtomicBool::new(false);
            let w = verite_core::model::Worker::start(&v, &cancel)?;
            println!("işçi hazır: {} ({:.1} sn)", v.repo, w.load_seconds);
            w.stop();
        }
        "status" => {
            let v = verite_core::model::variant(args.get(2).map(|s| s.as_str()).unwrap_or("q8"));
            println!("{:?} {:?} veri: {}", v.id, verite_core::model::status(&v), verite_core::model::paths().data.display());
        }
        "setup" => {
            use verite_core::model::SetupEvent;
            let v = verite_core::model::variant(args.get(2).map(|s| s.as_str()).unwrap_or("q8"));
            let (tx, rx) = std::sync::mpsc::channel();
            let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let h = std::thread::spawn(move || verite_core::model::install(&v, tx, cancel));
            let mut ok = false;
            for ev in rx {
                match ev {
                    SetupEvent::Stage(s) => eprintln!("== {s}"),
                    SetupEvent::Line(l) => eprintln!("   {l}"),
                    SetupEvent::Progress(p) => eprintln!("   %{:.1}", p * 100.0),
                    SetupEvent::Done => {
                        ok = true;
                        eprintln!("== tamam");
                    }
                    SetupEvent::Failed(e) => eprintln!("== HATA: {e}"),
                }
            }
            h.join().ok();
            if !ok {
                std::process::exit(1);
            }
        }
        // gen <girdi> <çıktı.png> [q4|q8] [oto|hafif|guclu]
        "gen" => {
            let seg = verite_core::seg::Segmenter::new()?;
            let mut doc = Document::open(Path::new(&args[2]), &seg)?;
            let v = verite_core::model::variant(args.get(4).map(|s| s.as_str()).unwrap_or("q8"));
            let mode = args.get(5).map(|s| s.as_str()).unwrap_or("oto");
            let s = if mode == "oto" { auto_settings(&doc.stats) } else { preset(mode, &doc.stats) };
            let cancel = std::sync::atomic::AtomicBool::new(false);
            let t = std::time::Instant::now();
            let mut w = verite_core::model::Worker::start(&v, &cancel)?;
            eprintln!("model yüklendi {:?}", t.elapsed());
            let mut s = s;
            if let Ok(r) = std::env::var("VERITE_TEST_REGEN") {
                s.model.regen = r.parse().unwrap_or(s.model.regen);
            }
            let mut req = doc.gen_request(&s);
            if let Ok(pr) = std::env::var("VERITE_TEST_PROMPT") {
                req.jobs.iter_mut().for_each(|j| j.prompt = pr.clone());
            }
            eprintln!("{} karo, {} adım", req.jobs.len(), req.steps);
            let g = verite_core::model::generate(req, &mut w, &cancel, &mut |p| eprintln!("  karo {}/{} adım {}/{}", p.tile + 1, p.tiles, p.step, p.steps))?;
            eprintln!("üretim {:.1} sn", g.seconds);
            if let Some(dbg) = args.get(6) {
                g.model_in.save_png8_plain(Path::new(&format!("{dbg}_in.png")))?;
                g.model_out.save_png8_plain(Path::new(&format!("{dbg}_out.png")))?;
            }
            doc.set_generated(Some(g));
            doc.render(&s).save_png8(Path::new(&args[3]))?;
            w.stop();
        }
        _ => eprintln!("kullanım: verite-cli seg|analyze|render|modelin|bench ..."),
    }
    Ok(())
}

#[allow(dead_code)]
pub fn bench(path: &str) -> anyhow::Result<()> {
    use verite_core::{camera, seg, tone};
    use std::time::Instant;
    let t = Instant::now();
    let src = Rgb::load(Path::new(path))?;
    eprintln!("yükle            {:?}", t.elapsed());
    let s = seg::Segmenter::new()?;
    let t = Instant::now();
    let m = s.segment(&src)?;
    eprintln!("segment          {:?}", t.elapsed());
    let t = Instant::now();
    let mf = m.resized(src.w, src.h);
    eprintln!("maske büyüt      {:?}", t.elapsed());
    let t = Instant::now();
    let st = verite_core::analyze::measure(&src, &m);
    eprintln!("ölçüm            {:?}", t.elapsed());
    let set = auto_settings(&st);
    let t = Instant::now();
    let lin = src.to_linear();
    eprintln!("  doğrusal       {:?}", t.elapsed());
    let t = Instant::now();
    let l = tone::lightness(&lin);
    eprintln!("  parlaklık      {:?}", t.elapsed());
    let t = Instant::now();
    let _ly = tone::decompose(&l);
    eprintln!("  katmanlar      {:?}", t.elapsed());
    let t = Instant::now();
    let _d = tone::face_light_map(&l, &mf, 0.5, 0.5);
    eprintln!("  yüz ışığı      {:?}", t.elapsed());
    let t = Instant::now();
    let toned = tone::apply_tone(&src, &mf, &set.tone);
    eprintln!("ton (toplam)     {:?}", t.elapsed());
    let t = Instant::now();
    let _c = camera::apply_camera(&toned, &set.camera);
    eprintln!("kamera           {:?}", t.elapsed());
    let t = Instant::now();
    let det = verite_core::texture::extract_regen(&toned, &src);
    eprintln!("doku çıkar       {:?}", t.elapsed());
    let t = Instant::now();
    let _o = verite_core::texture::apply_regen(&toned, &det, &mf, &set.texture);
    eprintln!("doku uygula      {:?}", t.elapsed());
    Ok(())
}
