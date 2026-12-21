//! Stash / inventar: policka se najdou podle tmave modreho pozadi, ikony se porovnaji s ikonami z poe.ninja,
//! pocet kusu se precte z rohu policka (sablony cislic).
use crate::prices::Prices;
use crate::util::{area_resize, blur3};
use crate::Badge;
use image::{imageops, RgbImage};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub const CELL: u32 = 50; // velikost policka stashe v px (pri rozliseni hry 1920x1080)
pub const ICON_PX: u32 = 46; // velikost ikony uvnitr policka
const SIM_SURE: f32 = 0.85; // podobnost ikony: nad SURE jiste, pod MIN se nezobrazuje
const SIM_MIN: f32 = 0.75;
const MIN_CELLS: usize = 3;
/// stash vlevo, inventar vpravo (zlomky obrazovky: x0, y0, x1, y1)
const STASH_REGIONS: [(f32, f32, f32, f32); 2] = [(0.0, 0.11, 0.335, 0.68), (0.675, 0.52, 1.0, 0.80)];
/// barva pozadi policka s itemem (RGB)
const NAVY: [u8; 3] = [7, 8, 31];
const D: usize = 24;

pub fn icons_dir() -> std::path::PathBuf {
    crate::util::app_dir().join("ninja_icons")
}

fn icon_file(url: &str) -> String {
    let tail = url.rsplit("/poe2/").next().unwrap_or(url).to_lowercase();
    let mut out = String::new();
    let mut last_us = true;
    for c in tail.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
            last_us = false;
        } else if !last_us {
            out.push('_');
            last_us = true;
        }
    }
    format!("{}.webp", out.trim_matches('_'))
}

/// Popis ikony pro porovnani: maly rozmazany obrazek bez prumerne barvy, normalizovany. patch = 46x46 RGB.
fn desc(patch: &RgbImage) -> Vec<f32> {
    let n = ICON_PX as usize;
    let mut f = vec![0f32; n * n * 3];
    for y in 0..n {
        for x in 0..n {
            let p = patch.get_pixel(x as u32, y as u32).0;
            let navy = (y < 17 && x < 34) || (y >= 28 && x >= 30); // misto pro pocet kusu / rimskou cislici
            for c in 0..3 {
                f[(y * n + x) * 3 + c] = if navy { NAVY[c] } else { p[c] } as f32;
            }
        }
    }
    let mut s = area_resize(&f, n, n, 3, D, D);
    blur3(&mut s, D, D, 3);
    let mut mean = [0f32; 3];
    for i in 0..D * D {
        for c in 0..3 {
            mean[c] += s[i * 3 + c];
        }
    }
    for m in mean.iter_mut() {
        *m /= (D * D) as f32;
    }
    for i in 0..D * D {
        for c in 0..3 {
            s[i * 3 + c] -= mean[c];
        }
    }
    let norm = s.iter().map(|v| v * v).sum::<f32>().sqrt();
    if norm > 1e-6 {
        for v in s.iter_mut() {
            *v /= norm;
        }
    }
    s
}

#[derive(Default)]
struct BankData {
    names: Vec<String>,
    keys: Vec<String>,
    groups: HashMap<String, Vec<usize>>,
    mat: Vec<f32>,
}

#[derive(Clone, Default)]
pub struct IconBank {
    data: Arc<Mutex<Arc<BankData>>>,
    pub busy: Arc<AtomicBool>,
    pub ready: Arc<AtomicBool>,
}

impl IconBank {
    pub fn new() -> Self {
        Self::default()
    }

    fn snapshot(&self) -> Arc<BankData> {
        self.data.lock().unwrap().clone()
    }

    /// Stahne chybejici ikony (jednou, slusne po jedne) a postavi porovnavaci matici. Bezi na pozadi.
    pub fn sync(&self, images: HashMap<String, String>, contact: String) {
        if self.busy.swap(true, Ordering::SeqCst) {
            return;
        }
        let bank = self.clone();
        std::thread::spawn(move || {
            let _ = std::fs::create_dir_all(icons_dir());
            let ag = crate::prices::agent(&contact, 20);
            let mut urls: Vec<&String> = images.values().collect();
            urls.sort();
            urls.dedup();
            let mut fails = 0;
            for url in urls {
                let p = icons_dir().join(icon_file(url));
                if p.exists() {
                    continue;
                }
                match ag.get(url).call() {
                    Ok(mut r) if r.status().as_u16() == 200 => {
                        if let Ok(b) = r.body_mut().read_to_vec() {
                            let _ = std::fs::write(&p, b);
                        }
                    }
                    Ok(_) => {}
                    Err(e) => {
                        crate::log!("[ikony] stazeni selhalo: {e}");
                        fails += 1;
                        if fails >= 3 {
                            break;
                        }
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            bank.build(&images);
            bank.busy.store(false, Ordering::SeqCst);
        });
    }

    /// Synchronne (pro testy): postavi matici z uz stazenych ikon.
    pub fn build(&self, images: &HashMap<String, String>) {
        let mut names = Vec::new();
        let mut keys = Vec::new();
        let mut vecs: Vec<Vec<f32>> = Vec::new();
        let mut seen: HashMap<&String, Option<usize>> = HashMap::new();
        let mut entries: Vec<(&String, &String)> = images.iter().collect();
        entries.sort();
        for (name, url) in entries {
            let idx = *seen.entry(url).or_insert_with(|| {
                let p = icons_dir().join(icon_file(url));
                let im = image::open(&p).ok()?.to_rgba8();
                let im = imageops::resize(&im, ICON_PX, ICON_PX, imageops::FilterType::Lanczos3);
                let mut rgb = RgbImage::new(ICON_PX, ICON_PX);
                for (x, y, px) in im.enumerate_pixels() {
                    let a = px[3] as f32 / 255.0;
                    let mut o = [0u8; 3];
                    for c in 0..3 {
                        o[c] = (px[c] as f32 * a + NAVY[c] as f32 * (1.0 - a)) as u8;
                    }
                    rgb.put_pixel(x, y, image::Rgb(o));
                }
                vecs.push(desc(&rgb));
                Some(vecs.len() - 1)
            });
            // pozn.: vector index je spolecny pro vsechny nazvy se stejnou ikonou
            if let Some(vi) = idx {
                names.push((name.clone(), vi));
                keys.push(url.clone());
            }
        }
        let mut data = BankData::default();
        let mut mat = Vec::with_capacity(names.len() * D * D * 3);
        for (_, vi) in &names {
            mat.extend_from_slice(&vecs[*vi]);
        }
        for (i, k) in keys.iter().enumerate() {
            data.groups.entry(k.clone()).or_default().push(i);
        }
        data.names = names.into_iter().map(|(n, _)| n).collect();
        data.keys = keys;
        data.mat = mat;
        let (nn, ng) = (data.names.len(), data.groups.len());
        let ok = nn > 0;
        *self.data.lock().unwrap() = Arc::new(data);
        self.ready.store(ok, Ordering::SeqCst);
        crate::log!("[ikony] pripraveno: {nn} nazvu, {ng} ruznych ikon");
    }

    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::SeqCst)
    }
    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }
}

// ---------------------------------------------------------------- policka
/// Soucet masky na obdelniku pres integralni obraz.
struct Integral {
    w: usize,
    s: Vec<u32>,
}
impl Integral {
    fn new(mask: &[u8], w: usize, h: usize) -> Self {
        let mut s = vec![0u32; (w + 1) * (h + 1)];
        for y in 0..h {
            let mut row = 0u32;
            for x in 0..w {
                row += mask[y * w + x] as u32;
                s[(y + 1) * (w + 1) + x + 1] = s[y * (w + 1) + x + 1] + row;
            }
        }
        Integral { w: w + 1, s }
    }
    fn sum(&self, x: usize, y: usize, rw: usize, rh: usize) -> f32 {
        let w = self.w;
        let a = self.s[y * w + x] as i64;
        let b = self.s[y * w + x + rw] as i64;
        let c = self.s[(y + rh) * w + x] as i64;
        let d = self.s[(y + rh) * w + x + rw] as i64;
        (d - b - c + a) as f32
    }
}

fn is_navy(p: [u8; 3]) -> bool {
    let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
    r <= 16 && g <= 18 && (20..=52).contains(&b) && (b - r) >= 14
}

/// Leve horni rohy policek s itemem. Policko ma tmave modre pozadi; ikona zakryva stred, ale okraj
/// zustava modry -> sablona s prstencem (+1 vnitrni okraj, -1 mezera kolem policka).
pub fn find_cells(img: &RgbImage, region: (u32, u32, u32, u32), thr: f32) -> Vec<(i32, i32)> {
    let (x0, y0, x1, y1) = region;
    let (rw, rh) = ((x1 - x0) as usize, (y1 - y0) as usize);
    let mut mask = vec![0u8; rw * rh];
    for y in 0..rh {
        for x in 0..rw {
            mask[y * rw + x] = is_navy(img.get_pixel(x0 + x as u32, y0 + y as u32).0) as u8;
        }
    }
    let integ = Integral::new(&mask, rw, rh);
    let (band, grow) = (4usize, 4usize);
    let mut found: Vec<(f32, i32, i32)> = Vec::new();
    // inset 4: policka se zlatym okrajem (vyssi tier essenci apod.) - okraj neni modry, modre pozadi zacina az uvnitr
    for (inset, s0) in [(0usize, 49usize), (0, 50), (0, 51), (4, 49), (4, 50), (4, 51)] {
        let s = s0 - 2 * inset;
        let n = s + 2 * grow;
        if rw < n || rh < n {
            continue;
        }
        let core = s - 2 * band;
        let n_in = (s * s - core * core) as f32;
        let n_out = (n * n - s * s) as f32;
        for py in 0..=(rh - n) {
            for px in 0..=(rw - n) {
                let s_out = integ.sum(px, py, n, n);
                let s_in = integ.sum(px + grow, py + grow, s, s);
                let s_core = integ.sum(px + grow + band, py + grow + band, core, core);
                let score = (s_in - s_core) / n_in - (s_out - s_in) / n_out;
                if score >= thr {
                    let prio = if inset == 0 { 1.0 } else { 0.0 }; // bez zlateho okraje ma prednost
                    found.push((score + prio, (px + x0 as usize + grow - inset) as i32, (py + y0 as usize + grow - inset) as i32));
                }
            }
        }
    }
    found.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
    let mut cells: Vec<(i32, i32)> = Vec::new();
    for (_, x, y) in found {
        if cells.iter().all(|a| (x - a.0).pow(2) + (y - a.1).pow(2) > 40 * 40) {
            cells.push((x, y));
        }
    }
    cells
}

fn minc(p: &image::Rgb<u8>) -> u8 {
    p.0[0].min(p.0[1]).min(p.0[2])
}

/// Pocet rimskych cislic (I / II / III) v pravem dolnim rohu policka.
fn count_marks(cell: &RgbImage) -> u32 {
    let mut runs = 0;
    let mut prev = false;
    for x in 32..49u32 {
        let n = (28..48u32).filter(|&y| minc(cell.get_pixel(x, y)) >= 190).count();
        let v = n >= 4;
        if v && !prev {
            runs += 1;
        }
        prev = v;
    }
    runs
}

const DIGIT_ROWS: [(&str, [&str; 12]); 10] = [
    ("0", ["00059600", "06789860", "58544585", "99300399", "97200279", "91000019", "91011019", "97211019", "99311269", "99311399", "79422497", "08999980"]),
    ("1", ["99999999", "33599999", "00399999", "00399999", "00399999", "00399999", "00399999", "00399999", "00399999", "00399999", "00399999", "00399999"]),
    ("2", ["05890000", "78997750", "86449960", "52009960", "00009960", "00009960", "00009300", "00279300", "03694101", "37860001", "99722222", "99999999"]),
    ("3", ["04997000", "89999888", "96223999", "21002999", "00056963", "00079975", "00046999", "00002999", "00002999", "00002999", "11112998", "99999940"]),
    ("4", ["00004600", "00059600", "00589601", "00699600", "05479600", "08359600", "45159600", "94379733", "99999997", "77789960", "00059600", "22159601"]),
    ("5", ["99999999", "96222222", "95000000", "97444410", "77799952", "00079999", "00002999", "22202999", "22202999", "11102999", "12223987", "78999940"]),
    ("6", ["00059980", "07895398", "08951022", "79410000", "99346640", "99656985", "99622699", "99300399", "99311399", "79410397", "08941380", "08999980"]),
    ("7", ["99999999", "11113999", "00002999", "00002964", "00035940", "00079730", "01287000", "03886000", "14931024", "67920146", "99921420", "97411444"]),
    ("8", ["01688710", "17844870", "89411480", "89313770", "38767720", "03799600", "04479840", "48337984", "97203799", "93101497", "89314980", "08999860"]),
    ("9", ["00055000", "08999980", "99304980", "99300399", "99300399", "99300399", "99999999", "00695399", "00004980", "00004980", "99999600", "08995000"]),
];

fn digit_templates() -> Vec<(char, Vec<f32>)> {
    DIGIT_ROWS
        .iter()
        .map(|(d, rows)| {
            let v: Vec<f32> = rows.iter().flat_map(|r| r.chars().map(|c| c.to_digit(10).unwrap() as f32 / 9.0)).collect();
            (d.chars().next().unwrap(), v)
        })
        .collect()
}

/// Pocet kusu z leveho horniho rohu policka (bila cisla -> jednotlive cislice -> sablony). None = neprecteno.
fn read_count(cell: &RgbImage, tpl: &[(char, Vec<f32>)]) -> Option<u32> {
    let (w, h) = (46usize, 20usize);
    let mut b = vec![false; w * h];
    for y in 0..h {
        for x in 0..w {
            b[y * w + x] = minc(cell.get_pixel(x as u32, y as u32)) >= 140;
        }
    }
    // spojite komponenty (8-okoli)
    let mut label = vec![false; w * h];
    let mut comps: Vec<(usize, usize, usize, usize, usize)> = Vec::new(); // x, y, w, h, area
    for sy in 0..h {
        for sx in 0..w {
            if !b[sy * w + sx] || label[sy * w + sx] {
                continue;
            }
            let (mut x0, mut y0, mut x1, mut y1, mut area) = (sx, sy, sx, sy, 0usize);
            let mut stack = vec![(sx, sy)];
            label[sy * w + sx] = true;
            while let Some((x, y)) = stack.pop() {
                area += 1;
                x0 = x0.min(x);
                x1 = x1.max(x);
                y0 = y0.min(y);
                y1 = y1.max(y);
                for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                        if nx < 0 || ny < 0 || nx >= w as i32 || ny >= h as i32 {
                            continue;
                        }
                        let i = ny as usize * w + nx as usize;
                        if b[i] && !label[i] {
                            label[i] = true;
                            stack.push((nx as usize, ny as usize));
                        }
                    }
                }
            }
            let (cw, ch) = (x1 - x0 + 1, y1 - y0 + 1);
            if (8..=14).contains(&ch) && (2..=10).contains(&cw) && area >= 8 && y0 <= 8 {
                comps.push((x0, y0, cw, ch, area));
            }
        }
    }
    comps.sort_by_key(|c| c.0);
    let mut text = String::new();
    let mut end: Option<usize> = None;
    for (x, y, cw, ch, _) in comps {
        if (end.is_none() && x > 14) || end.map_or(false, |e| x > e && x - e > 5) {
            break; // cislice jdou tesne za sebou od leveho okraje
        }
        let mut bm = vec![0f32; cw * ch];
        for yy in 0..ch {
            for xx in 0..cw {
                bm[yy * cw + xx] = if b[(y + yy) * w + x + xx] { 255.0 } else { 0.0 };
            }
        }
        let s = area_resize(&bm, cw, ch, 1, 8, 12);
        let mut best = ('0', f32::MAX);
        for (d, t) in tpl {
            let dist: f32 = t.iter().zip(&s).map(|(a, b)| (a - b / 255.0).abs()).sum();
            if dist < best.1 {
                best = (*d, dist);
            }
        }
        if best.1 > 27.0 {
            break; // nepodoba se zadne cislici -> odlesk v umeni ikony
        }
        text.push(best.0);
        end = Some(x + cw);
    }
    text.parse().ok()
}

fn tier(name: &str) -> u8 {
    if name.starts_with("perfect ") {
        3
    } else if name.starts_with("greater ") {
        2
    } else {
        0
    }
}

fn crop(img: &RgbImage, x: i32, y: i32, w: u32, h: u32) -> RgbImage {
    imageops::crop_imm(img, x as u32, y as u32, w, h).to_image()
}

/// Policka stashe / inventare -> stitky. None = ikony jeste nejsou pripravene, Some(prazdne) = zadny stash.
pub fn scan_stash(img: &RgbImage, ox: i32, oy: i32, prices: &Prices, bank: &IconBank, debug: bool) -> Option<Vec<Badge>> {
    if !bank.is_ready() {
        return None;
    }
    let snap = bank.snapshot();
    let bd = &*snap;
    let (w, h) = (img.width(), img.height());
    let mut cells = Vec::new();
    for (a, b, c, d) in STASH_REGIONS {
        let reg = ((a * w as f32) as u32, (b * h as f32) as u32, (c * w as f32) as u32, (d * h as f32) as u32);
        cells.extend(find_cells(img, reg, 0.26));
    }
    cells.retain(|&(x, y)| x + CELL as i32 <= w as i32 && y + CELL as i32 <= h as i32);
    if debug {
        crate::log!("[stash] policek: {}", cells.len());
    }
    if cells.len() < MIN_CELLS {
        return Some(vec![]);
    }
    let pad = ((CELL - ICON_PX) / 2) as i32;
    let tpl = digit_templates();
    let dim = D * D * 3;
    let mut out = Vec::new();
    for (x, y) in cells {
        let patch = crop(img, x + pad, y + pad, ICON_PX, ICON_PX);
        let dv = desc(&patch);
        let (mut bi, mut bs) = (0usize, f32::MIN);
        for i in 0..bd.names.len() {
            let row = &bd.mat[i * dim..(i + 1) * dim];
            let s: f32 = row.iter().zip(&dv).map(|(a, b)| a * b).sum();
            if s > bs {
                bs = s;
                bi = i;
            }
        }
        if bs < SIM_MIN {
            if debug {
                crate::log!("[stash] {x},{y} preskoceno: nejlepsi {} sim={bs:.2}", bd.names[bi]);
            }
            continue;
        }
        let cell = crop(img, x, y, CELL, CELL);
        let mut cnt = read_count(&cell, &tpl);
        // Veci, ktere se nestackuji (klice, lineage gemy), nemaji pocet -> bereme 1 kus, ale jen pri velmi jisté shode
        // (jinak by se napr. vybava v inventari spletla s klicem). U stackovatelnych veci bez prectenych cislic
        // (pocet se zobrazuje vzdy, i "1") je shoda podezrela.
        let url = &bd.keys[bi];
        if url.contains("/vaultkey/") || url.contains("/supportskillgem/") {
            if bs < 0.96 {
                continue;
            }
            cnt = Some(1);
        } else if cnt.is_none() && bs < 0.9 {
            continue;
        }
        let group: Vec<&String> = bd.groups[&bd.keys[bi]].iter().map(|&j| &bd.names[j]).collect();
        let marks = count_marks(&cell);
        let want = if marks >= 3 { 3 } else if marks == 2 { 2 } else { 0 };
        let mut pick: Vec<&String> = group.iter().copied().filter(|n| tier(n) == want).collect();
        if pick.is_empty() {
            pick = group.clone();
        }
        let mut units: Vec<f64> = pick.iter().filter_map(|n| prices.ex_of(n)).collect();
        if units.is_empty() {
            continue;
        }
        units.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let n = cnt.unwrap_or(1) as f64;
        let mut txt = if units.len() > 1 && units[units.len() - 1] > units[0] * 1.15 {
            prices.money_range(units[0] * n, units[units.len() - 1] * n) // stejna ikona, ruzne nazvy
        } else {
            let mut t = prices.money(units[0] * n);
            if cnt.is_none() {
                t.push_str(" x?");
            }
            if bs < SIM_SURE {
                t = format!("~{t}");
            }
            t
        };
        if txt.is_empty() {
            txt = "?".into();
        }
        if debug {
            crate::log!("[stash] {x},{y} {} sim={bs:.2} marks={marks} pocet={cnt:?} -> {txt}", pick[0]);
        }
        let mut b = Badge::new(ox + x + CELL as i32 / 2, oy + y + CELL as i32 - 15, txt);
        b.small = true;
        b.center = true;
        out.push(b);
    }
    Some(out)
}
