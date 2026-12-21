use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;

/// Slozka s programem (tam lezi settings.json, ninja_icons, tesseract, log...).
pub fn app_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|x| x.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."))
    })
    .clone()
}

pub fn log_path() -> PathBuf {
    app_dir().join("poe2_overlay.log")
}

/// Zapise radek do poe2_overlay.log (a na stderr).
pub fn log(msg: &str) {
    let line = format!("{} {}\n", now_str(), msg);
    eprint!("{}", line);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log_path()) {
        let _ = f.write_all(line.as_bytes());
    }
}

/// Pred startem zkrati prilis velky log.
pub fn trim_log() {
    if let Ok(m) = std::fs::metadata(log_path()) {
        if m.len() > 1_000_000 {
            let _ = std::fs::remove_file(log_path());
        }
    }
}

#[cfg(windows)]
fn now_str() -> String {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let t = unsafe { GetLocalTime() };
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

#[cfg(not(windows))]
fn now_str() -> String {
    String::new()
}

#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => { $crate::util::log(&format!($($arg)*)) };
}

/// Zmensi vicekanalovy f32 obrazek "plosnym" prumerovanim (jako OpenCV INTER_AREA).
pub fn area_resize(src: &[f32], sw: usize, sh: usize, c: usize, dw: usize, dh: usize) -> Vec<f32> {
    fn weights(sn: usize, dn: usize) -> Vec<Vec<(usize, f32)>> {
        let scale = sn as f32 / dn as f32;
        (0..dn)
            .map(|d| {
                let a = d as f32 * scale;
                let b = (d + 1) as f32 * scale;
                let mut v = Vec::new();
                let mut i = a.floor() as usize;
                while (i as f32) < b && i < sn {
                    let lo = a.max(i as f32);
                    let hi = b.min((i + 1) as f32);
                    if hi > lo {
                        v.push((i, (hi - lo) / scale));
                    }
                    i += 1;
                }
                v
            })
            .collect()
    }
    let wx = weights(sw, dw);
    let wy = weights(sh, dh);
    // vodorovne
    let mut tmp = vec![0f32; dw * sh * c];
    for y in 0..sh {
        for (dx, ws) in wx.iter().enumerate() {
            for ch in 0..c {
                let mut acc = 0.0;
                for &(sx, w) in ws {
                    acc += src[(y * sw + sx) * c + ch] * w;
                }
                tmp[(y * dw + dx) * c + ch] = acc;
            }
        }
    }
    // svisle
    let mut out = vec![0f32; dw * dh * c];
    for (dy, ws) in wy.iter().enumerate() {
        for x in 0..dw {
            for ch in 0..c {
                let mut acc = 0.0;
                for &(sy, w) in ws {
                    acc += tmp[(sy * dw + x) * c + ch] * w;
                }
                out[(dy * dw + x) * c + ch] = acc;
            }
        }
    }
    out
}

/// Gaussovo rozmazani 3x3 (sigma 0.8, jako cv2.GaussianBlur((3,3),0)), okraje zrcadlene.
pub fn blur3(data: &mut [f32], w: usize, h: usize, c: usize) {
    const K: [f32; 3] = [0.25, 0.5, 0.25];
    let refl = |i: i32, n: usize| -> usize {
        let n = n as i32;
        let mut i = i;
        if i < 0 {
            i = -i;
        }
        if i >= n {
            i = 2 * (n - 1) - i;
        }
        i.clamp(0, n - 1) as usize
    };
    let mut tmp = vec![0f32; data.len()];
    for y in 0..h {
        for x in 0..w {
            for ch in 0..c {
                let mut a = 0.0;
                for (k, wt) in K.iter().enumerate() {
                    a += data[(y * w + refl(x as i32 + k as i32 - 1, w)) * c + ch] * wt;
                }
                tmp[(y * w + x) * c + ch] = a;
            }
        }
    }
    for y in 0..h {
        for x in 0..w {
            for ch in 0..c {
                let mut a = 0.0;
                for (k, wt) in K.iter().enumerate() {
                    a += tmp[(refl(y as i32 + k as i32 - 1, h) * w + x) * c + ch] * wt;
                }
                data[(y * w + x) * c + ch] = a;
            }
        }
    }
}
