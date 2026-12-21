//! OCR pres Tesseract (tesseract.exe vedle programu). Kazde volani = jeden proces, dlazdice bezi paralelne.
use image::{imageops, GrayImage, RgbImage};
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

#[derive(Clone, Debug)]
pub struct Line {
    pub text: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

pub fn tesseract_path() -> &'static str {
    static P: OnceLock<String> = OnceLock::new();
    P.get_or_init(|| {
        let cands = [
            crate::util::app_dir().join("tesseract").join("tesseract.exe"),
            std::path::PathBuf::from(r"C:\Program Files\Tesseract-OCR\tesseract.exe"),
            std::path::PathBuf::from(r"C:\Program Files (x86)\Tesseract-OCR\tesseract.exe"),
        ];
        for c in cands {
            if c.exists() {
                return c.to_string_lossy().to_string();
            }
        }
        "tesseract".to_string()
    })
}

fn gray(img: &RgbImage) -> GrayImage {
    let mut g = GrayImage::new(img.width(), img.height());
    for (x, y, p) in img.enumerate_pixels() {
        let v = (p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114) / 1000;
        g.put_pixel(x, y, image::Luma([v as u8]));
    }
    g
}

fn run_tesseract(g: &GrayImage) -> String {
    let mut pgm = format!("P5\n{} {}\n255\n", g.width(), g.height()).into_bytes();
    pgm.extend_from_slice(g.as_raw());
    let child = Command::new(tesseract_path())
        .args(["stdin", "stdout", "--psm", "11", "tsv"])
        .env("OMP_THREAD_LIMIT", "1")
        .creation_flags(0x0800_0000)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else { return String::new() };
    if let Some(mut si) = child.stdin.take() {
        let _ = si.write_all(&pgm);
    }
    match child.wait_with_output() {
        Ok(o) => String::from_utf8_lossy(&o.stdout).to_string(),
        Err(_) => String::new(),
    }
}

/// [(text, x, y, w, h)] v souradnicich puvodniho obrazku.
/// thr=None: automaticky kontrast; thr=cislo: svetly text (jas > thr) na cerne, zbytek bile.
pub fn ocr_lines(img: &RgbImage, scale: u32, thr: Option<u8>) -> Vec<Line> {
    let mut g = gray(img);
    match thr {
        Some(t) => {
            for p in g.pixels_mut() {
                p.0[0] = if p.0[0] > t { 0 } else { 255 };
            }
        }
        None => {
            let n = g.pixels().len().max(1) as u64;
            let mean = g.pixels().map(|p| p.0[0] as u64).sum::<u64>() / n;
            if mean < 128 {
                for p in g.pixels_mut() {
                    p.0[0] = 255 - p.0[0];
                }
            }
            let lo = g.pixels().map(|p| p.0[0]).min().unwrap_or(0);
            let hi = g.pixels().map(|p| p.0[0]).max().unwrap_or(255);
            if hi > lo {
                for p in g.pixels_mut() {
                    p.0[0] = ((p.0[0] - lo) as u32 * 255 / (hi - lo) as u32) as u8;
                }
            }
        }
    }
    let g = imageops::resize(&g, g.width() * scale, g.height() * scale, imageops::FilterType::CatmullRom);
    let tsv = run_tesseract(&g);
    parse_tsv(&tsv, scale as i32)
}

fn parse_tsv(tsv: &str, scale: i32) -> Vec<Line> {
    // (block, par, line) -> [slova, x0, y0, x1, y1]
    let mut order: Vec<(i32, i32, i32)> = Vec::new();
    let mut map = std::collections::HashMap::<(i32, i32, i32), (Vec<String>, i32, i32, i32, i32)>::new();
    for row in tsv.lines().skip(1) {
        let f: Vec<&str> = row.split('\t').collect();
        if f.len() < 12 {
            continue;
        }
        let text = f[11].trim();
        let conf: f32 = f[10].parse().unwrap_or(-1.0);
        if text.is_empty() || conf < 30.0 {
            continue;
        }
        let p = |i: usize| f[i].parse::<i32>().unwrap_or(0);
        let key = (p(2), p(3), p(4));
        let (x, y, w, h) = (p(6) / scale, p(7) / scale, p(8) / scale, p(9) / scale);
        let e = map.entry(key).or_insert_with(|| {
            order.push(key);
            (Vec::new(), x, y, x + w, y + h)
        });
        e.0.push(text.to_string());
        e.1 = e.1.min(x);
        e.2 = e.2.min(y);
        e.3 = e.3.max(x + w);
        e.4 = e.4.max(y + h);
    }
    order
        .into_iter()
        .map(|k| {
            let (w, x0, y0, x1, y1) = map.remove(&k).unwrap();
            Line { text: w.join(" "), x: x0, y: y0, w: x1 - x0, h: y1 - y0 }
        })
        .collect()
}

/// OCR po dlazdicich: cela obrazovka najednou cte hure nez mensi vyrezy; kazda dlazdice 2 zpusoby predzpracovani.
pub fn ocr_tiles(img: &RgbImage, scale: u32, cols: u32, rows: u32, overlap: u32, thrs: &[Option<u8>]) -> Vec<Line> {
    let (w, h) = (img.width(), img.height());
    let (tw, th) = (w / cols, h / rows);
    let mut jobs: Vec<(RgbImage, i32, i32, Option<u8>)> = Vec::new();
    for r in 0..rows {
        for c in 0..cols {
            let x0 = (c * tw).saturating_sub(overlap);
            let y0 = (r * th).saturating_sub(overlap);
            let x1 = ((c + 1) * tw + overlap).min(w);
            let y1 = ((r + 1) * th + overlap).min(h);
            let tile = imageops::crop_imm(img, x0, y0, x1 - x0, y1 - y0).to_image();
            for &t in thrs {
                jobs.push((tile.clone(), x0 as i32, y0 as i32, t));
            }
        }
    }
    let results = parallel(&jobs, |j| ocr_lines(&j.0, scale, j.3));
    let mut out: Vec<Line> = Vec::new();
    for (job, lines) in jobs.iter().zip(results) {
        for l in lines {
            let (gx, gy) = (l.x + job.1, l.y + job.2);
            let dup = out.iter().any(|a| {
                (gx - a.x).abs() < 12 && (gy - a.y).abs() < 12 && (a.text == l.text || a.text.chars().count() >= l.text.chars().count())
            });
            if !dup {
                out.push(Line { text: l.text, x: gx, y: gy, w: l.w, h: l.h });
            }
        }
    }
    out
}

/// map pres vice vlaken (max 12), zachovava poradi.
pub fn parallel<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(12).max(1);
    let next = AtomicUsize::new(0);
    let slots: Vec<std::sync::Mutex<Option<R>>> = (0..items.len()).map(|_| std::sync::Mutex::new(None)).collect();
    std::thread::scope(|s| {
        for _ in 0..n.min(items.len().max(1)) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                if i >= items.len() {
                    break;
                }
                *slots[i].lock().unwrap() = Some(f(&items[i]));
            });
        }
    });
    slots.into_iter().map(|m| m.into_inner().unwrap().unwrap()).collect()
}
