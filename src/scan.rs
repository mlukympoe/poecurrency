//! Skenery (tooltip, seznam Angie) + vlakno, ktere ceka na klavesy.
use crate::ocr::{ocr_lines, ocr_tiles};
use crate::prices::Prices;
use crate::textmatch::{match_name, MATCH_CUTOFF};
use crate::Badge;
use image::{imageops, RgbImage};
use regex::Regex;
use std::sync::OnceLock;

/// v seznamech prisnejsi shoda nazvu (useknuty text '1x Warding Rune of' se nesmi priradit k jinemu nazvu)
const LIST_CUTOFF: f32 = 0.9;
const MIN_LIST_MATCHES: usize = 3; // kolik ruznych znamych nazvu musi byt na obrazovce, aby se to brelo jako seznam
const TOOLTIP_BOX: (u32, u32) = (900, 700); // oblast kolem kurzoru, kde se hleda tooltip

fn stack_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?i)stack\s*size\W*(\d+)\s*/\s*\d+").unwrap())
}

fn dist(cur: (i32, i32), x: i32, y: i32, w: i32, h: i32) -> f32 {
    let dx = (x - cur.0).max(0).max(cur.0 - (x + w));
    let dy = (y - cur.1).max(0).max(cur.1 - (y + h));
    ((dx * dx + dy * dy) as f32).sqrt()
}

/// Dve veci podle toho, kde je kurzor:
/// - radek seznamu (Angie): uzky pruh kolem kurzoru -> nazev pod kurzorem, stitek ZA nazvem,
/// - tooltip (inventar/stash): hlavicka + 'Stack Size: N/M' -> stitek NAD tooltipem.
/// `cur` = kurzor v souradnicich snimku.
pub fn scan_tooltip(img: &RgbImage, ox: i32, oy: i32, prices: &Prices, debug: bool, cur: Option<(i32, i32)>) -> Option<Badge> {
    let lines = ocr_lines(img, 2, None);
    let mut count = 1u32;
    for l in &lines {
        if let Some(m) = stack_re().captures(&l.text) {
            count = m[1].parse().unwrap_or(1);
        }
    }
    // 1) radek pod kurzorem (jen kdyz neni videt 'Stack Size')
    if let (Some(cur), 1) = (cur, count) {
        let sx0 = (cur.0 - 300).max(0);
        let sy0 = (cur.1 - 45).max(0);
        let sx1 = (cur.0 + 300).min(img.width() as i32);
        let sy1 = (cur.1 + 45).min(img.height() as i32);
        if sx1 > sx0 && sy1 > sy0 {
            let strip = imageops::crop_imm(img, sx0 as u32, sy0 as u32, (sx1 - sx0) as u32, (sy1 - sy0) as u32).to_image();
            let mut best: Option<(f32, String, i32, i32, i32, i32)> = None;
            for (sc, thr) in [(3u32, None), (2, None), (3, Some(150u8)), (3, Some(120))] {
                for l in ocr_lines(&strip, sc, thr) {
                    let name = match_name(&l.text, &prices.names, MATCH_CUTOFF);
                    if debug {
                        crate::log!("[radek x{sc} thr={thr:?}] {:?} -> {:?}", l.text, name.as_ref().map(|n| &n.0));
                    }
                    if let Some((name, _)) = name {
                        let d = dist((cur.0 - sx0, cur.1 - sy0), l.x, l.y, l.w, l.h);
                        if d <= 70.0 && best.as_ref().map_or(true, |b| d < b.0) {
                            best = Some((d, name, l.x + sx0, l.y + sy0, l.w, l.h));
                        }
                    }
                }
                if best.is_some() {
                    break;
                }
            }
            if let Some((_, name, x, y, w, _)) = best {
                let t = prices.fmt(&name, 1)?;
                return Some(Badge::new(ox + x + w + 10, oy + y - 2, t));
            }
        }
    }
    // 2) tooltip: hlavicka je nejvyssi nalezeny nazev
    let mut best: Option<(String, i32, i32)> = None;
    for l in &lines {
        let name = match_name(&l.text, &prices.names, MATCH_CUTOFF);
        if debug {
            crate::log!("[tooltip] {:?} -> {:?}", l.text, name.as_ref().map(|n| &n.0));
        }
        if let Some((n, _)) = name {
            if best.as_ref().map_or(true, |b| l.y < b.2) {
                best = Some((n, l.x, l.y));
            }
        }
    }
    let (name, x, y) = best?;
    Some(Badge::new(ox + x, oy + y - 34, prices.fmt(&name, count)?))
}

struct Cand {
    score: f32,
    name: String,
    x: i32,
    y: i32,
    h: i32,
    xe: i32,
    two: bool,
}

/// Okno se seznamem (Angie...): kdyz je na obrazovce >= MIN_LIST_MATCHES ruznych nazvu, ke kazdemu pripise cenu.
pub fn scan_list(img: &RgbImage, ox: i32, oy: i32, prices: &Prices, debug: bool) -> Vec<Badge> {
    let mut lines = ocr_tiles(img, 2, 4, 3, 100, &[None, Some(150)]);
    lines.sort_by_key(|l| (l.y, l.x));
    if debug {
        for l in &lines {
            crate::log!("[ocr] {:>4},{:>4} {:?}", l.x, l.y, l.text);
        }
    }
    let mut cands: Vec<Cand> = Vec::new();
    let mut used = std::collections::HashSet::new();
    for (i, l) in lines.iter().enumerate() {
        // nazvy itemu jsou "Title Case"; text jen VELKYMI pismeny je napis z mapy / nadpis nebo vymysl OCR ze sumu
        let letters = l.text.chars().filter(|c| c.is_alphabetic()).count();
        let upper = l.text.chars().filter(|c| c.is_uppercase()).count();
        if letters > 0 && upper * 2 > letters {
            continue;
        }
        if let Some((name, score)) = match_name(&l.text, &prices.names, LIST_CUTOFF) {
            used.insert(i);
            cands.push(Cand { score, name, x: l.x, y: l.y, h: l.h, xe: l.x + l.w, two: false });
        }
    }
    // dvouradkove nazvy ("Greater Orb of" / "II Augmentation")
    for i in 0..lines.len() {
        if used.contains(&i) {
            continue;
        }
        let l1 = &lines[i];
        for j in (i + 1)..lines.len().min(i + 16) {
            let l2 = &lines[j];
            if used.contains(&j) || !(l1.y + l1.h - 3 <= l2.y && l2.y <= l1.y + l1.h + l1.h) || (l2.x - l1.x).abs() > 110 {
                continue;
            }
            if let Some((name, score)) = match_name(&format!("{} {}", l1.text, l2.text), &prices.names, 0.88) {
                used.insert(i);
                used.insert(j);
                cands.push(Cand { score, name, x: l2.x, y: l2.y, h: l2.h, xe: l2.x + l2.w, two: true });
                break;
            }
        }
    }
    // nejlepsi skore vyhrava; kandidat na stejnem miste jako uz prijaty se zahodi
    cands.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap());
    let mut acc: Vec<Cand> = Vec::new();
    for c in cands {
        if acc.iter().any(|a| (c.x - a.x).abs() < 70 && (c.y - a.y).abs() < 16) {
            continue;
        }
        if acc.iter().any(|a| a.name == c.name && (c.x - a.x).abs() < 140 && (c.y - a.y).abs() < 32) {
            continue;
        }
        if c.score < 1.0 && acc.iter().any(|a| a.name == c.name && a.score >= 1.0) {
            continue;
        }
        if debug {
            crate::log!("[seznam] {} ({:.2}) @ {},{}", c.name, c.score, c.x, c.y);
        }
        acc.push(c);
    }
    let distinct: std::collections::HashSet<&String> = acc.iter().map(|a| &a.name).collect();
    if distinct.len() < MIN_LIST_MATCHES {
        return vec![];
    }
    // Stitek do praveho dolniho rohu bunky (pod nazev), ne za nazev - tam by prekryval sousedni sloupec.
    let mut xs: Vec<i32> = acc.iter().map(|a| a.x).collect();
    xs.sort();
    let mut cols: Vec<i32> = Vec::new();
    for x in xs {
        if cols.last().map_or(true, |&l| x - l > 60) {
            cols.push(x);
        }
    }
    let pitch = if cols.len() > 1 { (cols[cols.len() - 1] - cols[0]) as f32 / (cols.len() - 1) as f32 } else { 213.0 };
    let cell_right = |x: i32| -> i32 {
        let c = *cols.iter().min_by_key(|&&v| (v - x).abs()).unwrap();
        let nxt = cols.iter().find(|&&v| v > c + 100);
        nxt.map_or((c as f32 + pitch) as i32, |&n| n) - 50
    };
    // Seznam v jednom sloupci (napr. Runeshape): nazvy jsou pod sebou (casto zarovnane doprava), zadne dva na stejne
    // vysce -> stitek hned ZA koncem nazvu, svisle na jeho radku (sloupce podle zacatku textu tu nedavaji smysl).
    let single_col = !acc.iter().enumerate().any(|(i, a)| acc.iter().skip(i + 1).any(|b| (a.y - b.y).abs() < 12 && (a.x - b.x).abs() > 100));
    if single_col {
        return acc
            .iter()
            .filter_map(|a| {
                let t = prices.fmt(&a.name, 1)?;
                let mut b = Badge::new(ox + a.xe - 2, oy + a.y + a.h / 2 - 9, t);
                b.small = true;
                Some(b)
            })
            .collect();
    }
    acc.iter()
        .filter_map(|a| {
            let t = prices.fmt(&a.name, 1)?;
            let y = if a.two { a.y - 7 } else { a.y + a.h + 1 };
            let mut b = Badge::new(ox + cell_right(a.x), oy + y, t);
            b.small = true;
            b.right = true;
            Some(b)
        })
        .collect()
}

pub fn tooltip_region(pos: (i32, i32), screen: (u32, u32)) -> (u32, u32, u32, u32) {
    let (w, h) = (TOOLTIP_BOX.0.min(screen.0), TOOLTIP_BOX.1.min(screen.1));
    let left = (pos.0 - w as i32 / 2).clamp(0, (screen.0 - w) as i32) as u32;
    let top = (pos.1 - h as i32 / 2).clamp(0, (screen.1 - h) as i32) as u32;
    (left, top, w, h)
}

// ================================================================ vlakno s klavesami
#[cfg(windows)]
pub use scanner::run_scanner;

#[cfg(windows)]
mod scanner {
    use super::*;
    use crate::stash::scan_stash;
    use crate::win;
    use crate::Shared;
    use std::sync::atomic::Ordering;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    struct Edge {
        spec: String,
        keys: Vec<u32>,
        was: bool,
    }
    impl Edge {
        fn new(spec: &str) -> Self {
            Edge { spec: spec.to_string(), keys: win::parse_hotkey(spec).unwrap_or_default(), was: false }
        }
        fn pressed(&mut self) -> bool {
            let now = !self.keys.is_empty() && win::is_down(&self.keys);
            let hit = now && !self.was;
            self.was = now;
            hit
        }
    }

    struct State {
        sh: Arc<Shared>,
        tooltip: Vec<Badge>,
        listing: Vec<Badge>,
        t_tooltip: Instant,
        t_listing: Instant,
    }

    impl State {
        fn push(&self) {
            let mut all = self.tooltip.clone();
            all.extend(self.listing.clone());
            *self.sh.badges.lock().unwrap() = all;
            win::redraw(&self.sh);
        }

        /// Stitky se pri snimani skryji, aby neprekryvaly text pod sebou (a OCR necetlo vlastni stitky).
        fn hide_badges(&self) {
            if !self.tooltip.is_empty() || !self.listing.is_empty() {
                *self.sh.badges.lock().unwrap() = vec![];
                win::redraw(&self.sh);
                std::thread::sleep(Duration::from_millis(200));
            }
        }

        fn prices(&self) -> Prices {
            let mut p = self.sh.prices.read().unwrap().clone();
            p.convert = self.sh.settings.lock().unwrap().convert_units;
            p
        }

        fn do_tooltip(&mut self) -> (i32, i32) {
            self.hide_badges();
            let pos = win::cursor();
            let screen = win::screen_size();
            let (l, t, w, h) = tooltip_region(pos, screen);
            let img = win::capture(l, t, w, h);
            let prices = self.prices();
            let hit = scan_tooltip(&img, l as i32, t as i32, &prices, false, Some((pos.0 - l as i32, pos.1 - t as i32)));
            self.tooltip = hit.into_iter().collect();
            self.t_tooltip = Instant::now();
            self.push();
            pos
        }

        fn do_list(&mut self) {
            self.hide_badges();
            let (w, h) = win::screen_size();
            let img = win::capture(0, 0, w, h);
            let prices = self.prices();
            let t0 = Instant::now();
            let res = scan_stash(&img, 0, 0, &prices, &self.sh.bank, false);
            match res {
                Some(v) if !v.is_empty() => {
                    crate::log!("[stash] {} cen za {:.1} s", v.len(), t0.elapsed().as_secs_f32());
                    self.listing = v;
                }
                _ => {
                    let badges = scan_list(&img, 0, 0, &prices, false);
                    if !badges.is_empty() {
                        crate::log!("[seznam] {} cen za {:.1} s", badges.len(), t0.elapsed().as_secs_f32());
                        self.listing = badges;
                    } else {
                        let (x, y) = win::cursor();
                        let mut msg = "Nic nenalezeno".to_string();
                        if res.is_none() {
                            msg += if self.sh.bank.is_busy() { " (ikony se jeste pripravuji)" } else { " (ikony nejsou stazene)" };
                        }
                        self.listing = vec![Badge::new(x + 20, y + 20, msg)];
                    }
                }
            }
            self.t_listing = Instant::now();
            self.push();
        }
    }

    pub fn run_scanner(sh: Arc<Shared>) {
        let mut st = State {
            sh: sh.clone(),
            tooltip: vec![],
            listing: vec![],
            t_tooltip: Instant::now(),
            t_listing: Instant::now(),
        };
        let mk = |s: &crate::config::Settings| {
            (Edge::new(&s.hotkey_tooltip), Edge::new(&s.hotkey_list), Edge::new(&s.hotkey_pause), Edge::new(&s.hotkey_quit))
        };
        let mut set = sh.settings.lock().unwrap().clone();
        let (mut k_tip, mut k_list, mut k_pause, mut k_quit) = mk(&set);
        let mut shown_pos: Option<(i32, i32)> = None;
        loop {
            std::thread::sleep(Duration::from_millis(40));
            if sh.quit.load(Ordering::SeqCst) {
                return;
            }
            {
                let cur = sh.settings.lock().unwrap().clone();
                if cur != set {
                    set = cur;
                    (k_tip, k_list, k_pause, k_quit) = mk(&set);
                }
            }
            // pri zmene klaves v nastaveni se hrany prepocitaji (aby se nespustil sken pri ulozeni)
            if k_quit.pressed() {
                win::request_quit(&sh);
                return;
            }
            if win::capturing_hotkey() {
                continue; // okno nastaveni prave zachytava klavesu
            }
            if k_pause.pressed() {
                let p = !sh.paused.load(Ordering::SeqCst);
                sh.paused.store(p, Ordering::SeqCst);
                crate::log!("{}", if p { "[pauza]" } else { "[bezi]" });
                st.tooltip.clear();
                st.listing.clear();
                st.push();
                win::refresh_tray(&sh);
            }
            let (tip, lst) = (k_tip.pressed(), k_list.pressed());
            if sh.paused.load(Ordering::SeqCst) || sh.prices.read().unwrap().names.is_empty() {
                continue;
            }
            let now = Instant::now();
            let secs = Duration::from_secs_f32(set.badge_seconds.clamp(1.0, 120.0));
            // stitky mizi samy po case / pri pohybu mysi (jen zobrazeni)
            let pos = win::cursor();
            if !st.tooltip.is_empty() {
                let moved = shown_pos.map_or(false, |s| (pos.0 - s.0).abs() + (pos.1 - s.1).abs() > 12);
                if moved || now.duration_since(st.t_tooltip) > secs {
                    st.tooltip.clear();
                    st.push();
                }
            }
            if !st.listing.is_empty() && now.duration_since(st.t_listing) > secs {
                st.listing.clear();
                st.push();
            }
            if tip {
                std::thread::sleep(Duration::from_millis(150)); // nech hru vykreslit tooltip
                shown_pos = Some(st.do_tooltip());
            }
            if lst {
                st.do_list();
            }
        }
    }
}
