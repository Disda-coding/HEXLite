//! 速度探针：拆开 ORT 推理 / 后处理 / 批量 / 不同宽度 / 线程数，找 OCR 单轮的真实瓶颈。
//! 用法：cargo run --release --example speed_probe -- <crop1.png> <crop2.png> <crop3.png>

use hexlite_lib::capture::RgbImage;
use hexlite_lib::{config, preprocess};
use ort::session::Session;
use ort::value::Tensor;
use std::time::Instant;

fn load(path: &str) -> RgbImage {
    let img = image::open(path).expect("open").to_rgb8();
    RgbImage { width: img.width(), height: img.height(), data: img.into_raw() }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let crops: Vec<RgbImage> = args.iter().map(|a| load(a)).collect();
    let keys_p = config::resolve_model("PP-OCRv5_mobile_rec_keys.txt").unwrap();
    let model_p = config::resolve_model("PP-OCRv5_mobile_rec.onnx").unwrap();
    let ort = config::resolve_ort_dll();
    if let Some(p) = &ort {
        ort::init_from(p.to_string_lossy().to_string()).commit().unwrap();
    }

    let preps: Vec<_> = crops.iter().map(|c| preprocess::preprocess(c, None)).collect();
    for (i, p) in preps.iter().enumerate() {
        println!("crop{i}: {}x{} -> pre {:.1}ms, 模型输入 3x48x{} (T≈{})", crops[i].width, crops[i].height, 0.0, p.width, p.width / 8);
    }
    let _ = keys_p;

    for threads in [2usize, 4, 6, 8] {
        let mut s = Session::builder().unwrap().with_intra_threads(threads).unwrap().commit_from_file(&model_p).unwrap();
        let in_name = s.inputs[0].name.clone();
        let w = preps[0].width as usize;
        // 单张
        let mut t_single = vec![];
        let mut t_post = vec![];
        for _ in 0..30 {
            let t0 = Instant::now();
            let tensor = Tensor::from_array((vec![1usize, 3, 48, w], preps[0].chw.clone())).unwrap();
            let out = s.run(ort::inputs![in_name.as_str() => tensor]).unwrap();
            t_single.push(t0.elapsed().as_secs_f64() * 1000.0);
            let t1 = Instant::now();
            let (shape, data) = out[0].try_extract_tensor::<f32>().unwrap();
            let (steps, classes) = (shape[1] as usize, shape[2] as usize);
            // 模拟后处理：对每行做 ln
            let mut acc = 0f32;
            for t in 0..steps {
                let row = &data[t * classes..(t + 1) * classes];
                for &v in row.iter() {
                    acc += v.max(1e-12).ln();
                }
            }
            std::hint::black_box(acc);
            t_post.push(t1.elapsed().as_secs_f64() * 1000.0);
        }
        t_single.sort_by(|a, b| a.partial_cmp(b).unwrap());
        t_post.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!("threads={threads} 单张: run p50={:.2}ms, 后处理(ln 全量) p50={:.2}ms", t_single[15], t_post[15]);

        // 批处理：所有 crop 宽度一致才行
        if preps.iter().all(|p| p.width == preps[0].width) {
            let n = preps.len();
            let w = preps[0].width as usize;
            let mut chw = Vec::with_capacity(n * 3 * 48 * w);
            for p in &preps {
                chw.extend_from_slice(&p.chw);
            }
            let mut t_b = vec![];
            for _ in 0..30 {
                let t0 = Instant::now();
                let tensor = Tensor::from_array((vec![n, 3, 48, w], chw.clone())).unwrap();
                let out = s.run(ort::inputs![in_name.as_str() => tensor]).unwrap();
                std::hint::black_box(out.len());
                t_b.push(t0.elapsed().as_secs_f64() * 1000.0);
            }
            t_b.sort_by(|a, b| a.partial_cmp(b).unwrap());
            println!("threads={threads} 批量 n={n}: p50={:.2}ms", t_b[15]);
        }
    }
}