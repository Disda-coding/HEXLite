//! 无检测器兜底路径的离线基准：用真机夹具条带（2560×200，客户区 y=540..740）
//! 走一遍「宽带探针 → 裁框 → 预处理 → 批量 OCR → CTC 打分」，打印各段耗时 p50/p90
//! 以及识别结果（用来对照旧路径：旧版 3 张卡各抓一次 WGC ≈ 3×17ms + 逐张 OCR ≈ 44ms）。
//!
//! 用法：cargo run --release --example bench_offer -- <fixture1.png> [fixture2.png ...]
//! 夹具：src-tauri/tests/fixtures/offer_strip_3cards_2560x200.png 等。

use hexlite_lib::capture::RgbImage;
use hexlite_lib::{config, ctc, ocr, pipeline, preprocess};
use std::time::Instant;

const N: usize = 30;

fn pct(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn report(name: &str, v: &mut Vec<f64>) {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let avg = v.iter().sum::<f64>() / v.len().max(1) as f64;
    println!("  {name:<16} p50={:>6.2}ms p90={:>6.2}ms avg={:>6.2}ms", pct(v, 0.5), pct(v, 0.9), avg);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("用法: bench_offer <fixture.png> ...");
        std::process::exit(2);
    }
    let keys_p = config::resolve_model("PP-OCRv5_mobile_rec_keys.txt").expect("找不到字典");
    let model_p = config::resolve_model("PP-OCRv5_mobile_rec.onnx").expect("找不到 OCR 模型");
    let ort = config::resolve_ort_dll();
    let mut eng = ocr::OcrEngine::new(&model_p, &keys_p, ort.as_deref()).expect("加载 OCR 失败");
    let cat = hexlite_lib::catalog::Catalog::load(&config::data_dir()).expect("加载目录失败");
    let enc = ctc::CatalogEncoder::build(eng.keys(), &cat);
    println!("CTC 条目 {}（含去标点别名）", enc.entries.len());

    let (w, rh) = (2560i32, 1440i32);
    let k = rh as f64 / 1080.0;
    let fs = pipeline::resolution_scale(rh);
    let ch = ((47.0 * k).round() as i32).max(12);
    let cy = (433.0 * k).round() as i32;
    let pad = (8.0 * k).round() as i32;
    let sy = (cy - pad).max(0);
    let sh = (ch + pad * 2).min(rh - sy);
    let (_, fh) = pipeline::offer_crop_size(rh);
    let extra_top = fh / 2 + (10.0 * fs).round() as i32;
    let extra_bot = (10.0 * fs).round() as i32;
    let by = (sy - extra_top).max(0);
    let bh = (sh + extra_top + extra_bot).min(rh - by);
    println!("几何：客户区 {w}×{rh}，宽带 y={by} 高={bh}，标题条 top={} 高={sh}，裁框高={fh}", sy - by);
    // 夹具只有客户区 y=540..740：宽带顶若高于 540，就裁到夹具覆盖的范围（band_y 相应抬高）
    let band_y = by.max(540);
    let band_h = (by + bh - band_y).min(740 - band_y);

    for path in &args {
        let img = image::open(path).expect("打不开夹具").to_rgb8();
        let (iw, ih) = img.dimensions();
        assert_eq!((iw, ih), (2560, 200), "夹具应为 2560×200 条带（客户区 y=540..740）");
        let raw = img.into_raw();
        let y_off = (band_y - 540) as usize;
        let band0 = RgbImage {
            width: w as u32,
            height: band_h as u32,
            data: raw[y_off * w as usize * 3..(y_off + band_h as usize) * w as usize * 3].to_vec(),
        };
        println!("\n== {} ==", path);

        // 诊断：夹具量不到卡位时把卡名簇 / 布局匹配结果打印出来，别直接 panic
        if pipeline::probe_from_band(band0.clone(), (0, 0, w, rh), band_y, sy - band_y, sh).is_none() {
            let t_top = (sy - band_y) as usize;
            let strip = RgbImage {
                width: w as u32,
                height: sh as u32,
                data: band0.data[t_top * w as usize * 3..(t_top + sh as usize) * w as usize * 3].to_vec(),
            };
            let spans = pipeline::title_cluster_spans(&strip);
            let matched = pipeline::match_card_layout_spans(&spans, w, rh);
            println!("  探针未量到卡位：卡名簇 {} 个 (x0,x1,中心,金像素):", spans.len());
            for s in &spans {
                println!("    {:?}", s);
            }
            println!(
                "  布局匹配: {}（3/4 卡期望中心 789/1280/1771 与 545/1035/1525/2015）",
                match matched {
                    Some((n, cs, _)) => format!("{} 卡 {:?}", n, cs),
                    None => "对不上".into(),
                }
            );
            continue;
        }

        let mut t_probe = Vec::new();
        let mut t_crop = Vec::new();
        let mut t_prep = Vec::new();
        let mut t_ocr = Vec::new();
        let mut t_ctc = Vec::new();
        let mut t_total = Vec::new();
        let mut last_out: Vec<String> = Vec::new();
        for it in 0..N {
            let band = band0.clone(); // 模拟一次抓屏拿到的新图（不计时）
            let tt = Instant::now();
            let probe = pipeline::probe_from_band(band, (0, 0, w, rh), band_y, sy - band_y, sh).expect("夹具应量到卡位");
            t_probe.push(tt.elapsed().as_secs_f64() * 1000.0);
            let t0 = Instant::now();

            let t1 = Instant::now();
            let crops = pipeline::fallback_crops_from_probe(&probe);
            t_crop.push(t1.elapsed().as_secs_f64() * 1000.0);

            let t2 = Instant::now();
            let preps: Vec<_> = crops.iter().map(|(im, _)| preprocess::preprocess(im, None)).collect();
            t_prep.push(t2.elapsed().as_secs_f64() * 1000.0);

            let t3 = Instant::now();
            let res = eng.recognize_batch(&preps).expect("OCR 失败");
            t_ocr.push(t3.elapsed().as_secs_f64() * 1000.0);

            let t4 = Instant::now();
            let mut names = Vec::new();
            for r in &res {
                let m = enc.score(&r.logp, r.classes, -12.0);
                names.push(match m {
                    Some(m) => format!(
                        "{}（{} 分, ll {:.2}, margin {:.1}）[逐字「{}」{:.2}]",
                        cat.augments[m.augment_index].name,
                        m.score as i64,
                        m.best_ll,
                        m.margin,
                        r.text.trim(),
                        r.confidence
                    ),
                    None => format!("<无匹配> [逐字「{}」{:.2}]", r.text.trim(), r.confidence),
                });
            }
            t_ctc.push(t4.elapsed().as_secs_f64() * 1000.0);
            t_total.push(t0.elapsed().as_secs_f64() * 1000.0);
            if it == N - 1 {
                last_out = names;
            }
        }
        report("探针量卡位", &mut t_probe);
        report("宽带内裁框", &mut t_crop);
        report("预处理", &mut t_prep);
        report("批量 OCR", &mut t_ocr);
        report("CTC 打分", &mut t_ctc);
        report("合计(不含抓屏)", &mut t_total);
        println!("  最后一轮识别：");
        for (i, s) in last_out.iter().enumerate() {
            println!("    槽{i}: {s}");
        }
    }
}