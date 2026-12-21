//! Windows: snimek obrazovky, klavesy, pruhledny overlay, ikona u hodin (tray), okno Nastaveni.
use crate::config::Settings;
use crate::{Badge, Shared};
use image::RgbImage;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

// ---------------------------------------------------------------- klavesy
const NAMES: &[(&str, u32)] = &[
    ("CTRL", 0x11), ("ALT", 0x12), ("SHIFT", 0x10), ("SPACE", 0x20), ("TAB", 0x09), ("ENTER", 0x0D),
    ("MBUTTON", 0x04), ("XBUTTON1", 0x05), ("XBUTTON2", 0x06), ("BACKSPACE", 0x08), ("PAUSE", 0x13),
    ("PGUP", 0x21), ("PGDN", 0x22), ("END", 0x23), ("HOME", 0x24), ("INSERT", 0x2D), ("DELETE", 0x2E),
    ("LEFT", 0x25), ("UP", 0x26), ("RIGHT", 0x27), ("DOWN", 0x28), ("CAPSLOCK", 0x14), ("SCROLLLOCK", 0x91),
    ("`", 0xC0), ("-", 0xBD), ("=", 0xBB), ("[", 0xDB), ("]", 0xDD), (";", 0xBA), ("'", 0xDE),
    (",", 0xBC), (".", 0xBE), ("/", 0xBF), ("\\", 0xDC),
];

fn key_code(part: &str) -> Option<u32> {
    if let Some((_, v)) = NAMES.iter().find(|(n, _)| *n == part) {
        return Some(*v);
    }
    if let Some(n) = part.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
        if (1..=24).contains(&n) {
            return Some(0x6F + n);
        }
    }
    if let Some(n) = part.strip_prefix("NUM").and_then(|n| n.parse::<u32>().ok()) {
        if n <= 9 {
            return Some(0x60 + n);
        }
    }
    let mut ch = part.chars();
    if let (Some(c), None) = (ch.next(), ch.next()) {
        if c.is_ascii_alphanumeric() {
            return Some(c.to_ascii_uppercase() as u32);
        }
    }
    None
}

/// "CTRL+F6" -> [0x11, 0x75]
pub fn parse_hotkey(spec: &str) -> Result<Vec<u32>, String> {
    let mut keys = Vec::new();
    for part in spec.to_uppercase().replace(' ', "").split('+') {
        match key_code(part) {
            Some(k) => keys.push(k),
            None => return Err(format!("Neznámá klávesa: {part:?}")),
        }
    }
    if keys.is_empty() {
        return Err("Prázdná klávesa".into());
    }
    Ok(keys)
}

fn vk_name(vk: u32) -> Option<String> {
    if let Some((n, _)) = NAMES.iter().find(|(_, v)| *v == vk) {
        return Some(n.to_string());
    }
    if (0x70..=0x87).contains(&vk) {
        return Some(format!("F{}", vk - 0x6F));
    }
    if (0x60..=0x69).contains(&vk) {
        return Some(format!("NUM{}", vk - 0x60));
    }
    if (0x30..=0x39).contains(&vk) || (0x41..=0x5A).contains(&vk) {
        return char::from_u32(vk).map(|c| c.to_string());
    }
    None
}

pub fn is_down(keys: &[u32]) -> bool {
    keys.iter().all(|&k| unsafe { GetAsyncKeyState(k as i32) } as u16 & 0x8000 != 0)
}

fn down(vk: u32) -> bool {
    unsafe { GetAsyncKeyState(vk as i32) as u16 & 0x8000 != 0 }
}

pub fn cursor() -> (i32, i32) {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    (p.x, p.y)
}

pub fn screen_size() -> (u32, u32) {
    unsafe { (GetSystemMetrics(SM_CXSCREEN) as u32, GetSystemMetrics(SM_CYSCREEN) as u32) }
}

/// Snimek casti hlavniho monitoru (jen cteni obrazovky, do hry se nic neposila).
pub fn capture(l: u32, t: u32, w: u32, h: u32) -> RgbImage {
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let mut bi = BITMAPINFO::default();
        bi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bmp = CreateDIBSection(Some(screen), &bi, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
        let old = SelectObject(mem, bmp.into());
        let _ = BitBlt(mem, 0, 0, w as i32, h as i32, Some(screen), l as i32, t as i32, SRCCOPY | CAPTUREBLT);
        let src = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize);
        let mut img = RgbImage::new(w, h);
        for (i, p) in img.pixels_mut().enumerate() {
            p.0 = [src[i * 4 + 2], src[i * 4 + 1], src[i * 4]];
        }
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        img
    }
}

// ---------------------------------------------------------------- sdileny stav okna
const WM_REDRAW: u32 = WM_APP + 1;
const WM_TRAY: u32 = WM_APP + 2;
const WM_TRAYUPD: u32 = WM_APP + 3;
const WM_BALLOON: u32 = WM_APP + 4;
static SH: OnceLock<Arc<Shared>> = OnceLock::new();
static TASKBAR_CREATED: AtomicI32 = AtomicI32::new(0);
static SETTINGS_WND: AtomicIsize = AtomicIsize::new(0);
static CAPTURING: AtomicBool = AtomicBool::new(false);
static BALLOON: Mutex<(String, String)> = Mutex::new((String::new(), String::new()));

pub fn capturing_hotkey() -> bool {
    CAPTURING.load(Ordering::SeqCst)
}

fn hwnd_of(sh: &Shared) -> HWND {
    HWND(sh.overlay.load(Ordering::SeqCst) as *mut c_void)
}

fn post(sh: &Shared, msg: u32) {
    let h = hwnd_of(sh);
    if !h.0.is_null() {
        unsafe {
            let _ = PostMessageW(Some(h), msg, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn redraw(sh: &Shared) {
    post(sh, WM_REDRAW);
}
pub fn refresh_tray(sh: &Shared) {
    post(sh, WM_TRAYUPD);
}
pub fn request_quit(sh: &Shared) {
    sh.quit.store(true, Ordering::SeqCst);
    post(sh, WM_CLOSE);
}
pub fn balloon(sh: &Shared, title: &str, msg: &str) {
    *BALLOON.lock().unwrap() = (title.to_string(), msg.to_string());
    post(sh, WM_BALLOON);
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn fill_wide<const N: usize>(dst: &mut [u16; N], s: &str) {
    for (i, c) in s.encode_utf16().take(N - 1).enumerate() {
        dst[i] = c;
    }
}

fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(r as u32 | (g as u32) << 8 | (b as u32) << 16)
}

// ---------------------------------------------------------------- overlay (stitky)
unsafe fn paint_overlay(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let (w, h) = (rc.right, rc.bottom);
    let mem = CreateCompatibleDC(Some(hdc));
    let bmp = CreateCompatibleBitmap(hdc, w, h);
    let old = SelectObject(mem, bmp.into());
    let key = CreateSolidBrush(rgb(1, 1, 1));
    FillRect(mem, &rc, key);
    let _ = DeleteObject(key.into());

    if let Some(sh) = SH.get() {
        let badges: Vec<Badge> = sh.badges.lock().unwrap().clone();
        let dpi = GetDeviceCaps(Some(hdc), LOGPIXELSY).max(96);
        let mk = |pt: i32| {
            CreateFontW(-(pt * dpi / 72), 0, 0, 0, 700, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI"))
        };
        let (f_small, f_big) = (mk(9), mk(12));
        let pen = CreatePen(PS_SOLID, 1, rgb(0xc8, 0xa2, 0x4a));
        let brush = CreateSolidBrush(rgb(0x11, 0x11, 0x11));
        let (op, ob) = (SelectObject(mem, pen.into()), SelectObject(mem, brush.into()));
        SetBkMode(mem, TRANSPARENT);
        SetTextColor(mem, rgb(0xff, 0xd5, 0x4a));
        let (f8, f7) = (mk(8), mk(7));
        for b in badges.iter().filter(|b| !b.text.is_empty()) {
            let t: Vec<u16> = b.text.encode_utf16().collect();
            let mut sz = SIZE::default();
            if b.center {
                // stash: stitek vycentrovany pod polickem (58 px rozteč), nikdy sirsi nez policko
                let of = SelectObject(mem, f8.into());
                let _ = GetTextExtentPoint32W(mem, &t, &mut sz);
                if sz.cx + 6 > 56 {
                    SelectObject(mem, f7.into());
                    let _ = GetTextExtentPoint32W(mem, &t, &mut sz);
                }
                let (tx, ty) = (b.x - sz.cx / 2, b.y);
                let _ = Rectangle(mem, tx - 3, ty - 1, tx + sz.cx + 3, ty + sz.cy + 1);
                let _ = TextOutW(mem, tx, ty, &t);
                SelectObject(mem, of);
                continue;
            }
            let of = SelectObject(mem, if b.small { f_small } else { f_big }.into());
            let _ = GetTextExtentPoint32W(mem, &t, &mut sz);
            let tx = if b.right { b.x - 6 - sz.cx } else { b.x + 6 };
            let ty = b.y + 3;
            let _ = Rectangle(mem, tx - 5, ty - 2, tx + sz.cx + 5, ty + sz.cy + 2);
            let _ = TextOutW(mem, tx, ty, &t);
            SelectObject(mem, of);
        }
        SelectObject(mem, op);
        SelectObject(mem, ob);
        let _ = DeleteObject(pen.into());
        let _ = DeleteObject(brush.into());
        let _ = DeleteObject(f_small.into());
        let _ = DeleteObject(f_big.into());
        let _ = DeleteObject(f8.into());
        let _ = DeleteObject(f7.into());
    }
    let _ = BitBlt(hdc, 0, 0, w, h, Some(mem), 0, 0, SRCCOPY);
    SelectObject(mem, old);
    let _ = DeleteObject(bmp.into());
    let _ = DeleteDC(mem);
    let _ = EndPaint(hwnd, &ps);
}

// ---------------------------------------------------------------- ikona u hodin
fn make_icon() -> HICON {
    unsafe {
        let size = GetSystemMetrics(SM_CXSMICON).max(16) as u32;
        let png = image::load_from_memory(include_bytes!("../assets/alchemy.png")).unwrap().to_rgba8();
        let im = image::imageops::resize(&png, size, size, image::imageops::FilterType::Lanczos3);
        let mut bgra = Vec::with_capacity((size * size * 4) as usize);
        for p in im.pixels() {
            bgra.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
        }
        let color = CreateBitmap(size as i32, size as i32, 1, 32, Some(bgra.as_ptr() as *const c_void));
        let mask = CreateBitmap(size as i32, size as i32, 1, 1, None);
        let ii = ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
        let icon = CreateIconIndirect(&ii).unwrap_or_default();
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        icon
    }
}

fn tray_tip(sh: &Shared) -> String {
    let s = sh.settings.lock().unwrap();
    let state = if sh.paused.load(Ordering::SeqCst) { "POZASTAVENO" } else { "běží" };
    format!("PoE2 ceny v{} – {state}\n{}: tooltip, {}: ceny", crate::VERSION, s.hotkey_tooltip, s.hotkey_list)
}

unsafe fn nid(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut n = NOTIFYICONDATAW::default();
    n.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    n.hWnd = hwnd;
    n.uID = 1;
    n
}

unsafe fn tray_add(hwnd: HWND, icon: HICON, sh: &Shared) {
    let mut n = nid(hwnd);
    n.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    n.uCallbackMessage = WM_TRAY;
    n.hIcon = icon;
    fill_wide(&mut n.szTip, &tray_tip(sh));
    if !Shell_NotifyIconW(NIM_ADD, &n).as_bool() {
        crate::log!("[tray] pridani ikony selhalo");
    }
}

unsafe fn tray_update(hwnd: HWND, sh: &Shared) {
    let mut n = nid(hwnd);
    n.uFlags = NIF_TIP;
    fill_wide(&mut n.szTip, &tray_tip(sh));
    let _ = Shell_NotifyIconW(NIM_MODIFY, &n);
}

unsafe fn tray_balloon(hwnd: HWND, title: &str, msg: &str) {
    let mut n = nid(hwnd);
    n.uFlags = NIF_INFO;
    n.dwInfoFlags = NIIF_INFO;
    fill_wide(&mut n.szInfoTitle, title);
    fill_wide(&mut n.szInfo, msg);
    let _ = Shell_NotifyIconW(NIM_MODIFY, &n);
}

const ID_SETTINGS: usize = 1;
const ID_UPDATE: usize = 2;
const ID_PAUSE: usize = 3;
const ID_LOG: usize = 4;
const ID_QUIT: usize = 5;

unsafe fn tray_menu(hwnd: HWND, sh: &Shared) {
    let m = CreatePopupMenu().unwrap();
    let ver = wide(&format!("PoE2 Price Overlay v{}", crate::VERSION));
    let _ = AppendMenuW(m, MF_STRING | MF_GRAYED, 0, PCWSTR(ver.as_ptr()));
    let _ = AppendMenuW(m, MF_SEPARATOR, 0, PCWSTR::null());
    let items: [(usize, String); 4] = [
        (ID_SETTINGS, "Nastavení…".into()),
        (ID_PAUSE, if sh.paused.load(Ordering::SeqCst) { "Spustit (zapnout klávesy)".into() } else { "Pozastavit".into() }),
        (ID_UPDATE, "Zkontrolovat aktualizace".into()),
        (ID_LOG, "Otevřít složku programu".into()),
    ];
    for (id, t) in items {
        let t = wide(&t);
        let _ = AppendMenuW(m, MF_STRING, id, PCWSTR(t.as_ptr()));
    }
    let _ = AppendMenuW(m, MF_SEPARATOR, 0, PCWSTR::null());
    let q = wide("Konec");
    let _ = AppendMenuW(m, MF_STRING, ID_QUIT, PCWSTR(q.as_ptr()));
    let mut p = POINT::default();
    let _ = GetCursorPos(&mut p);
    let _ = SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, p.x, p.y, Some(0), hwnd, None);
    let _ = DestroyMenu(m);
    match cmd.0 as usize {
        ID_SETTINGS => open_settings(),
        ID_PAUSE => {
            let v = !sh.paused.load(Ordering::SeqCst);
            sh.paused.store(v, Ordering::SeqCst);
            sh.badges.lock().unwrap().clear();
            tray_update(hwnd, sh);
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        ID_UPDATE => {
            *sh.update_msg.lock().unwrap() = "Kontroluji…".into();
            sh.update_now.store(true, Ordering::SeqCst);
        }
        ID_LOG => {
            let d = wide(&crate::util::app_dir().to_string_lossy());
            ShellExecuteW(None, w!("open"), PCWSTR(d.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
        }
        ID_QUIT => request_quit(sh),
        _ => {}
    }
}

unsafe extern "system" fn overlay_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let sh = SH.get();
    match msg {
        WM_PAINT => {
            paint_overlay(hwnd);
            LRESULT(0)
        }
        WM_REDRAW => {
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_TRAYUPD => {
            if let Some(sh) = sh {
                tray_update(hwnd, sh);
            }
            LRESULT(0)
        }
        WM_BALLOON => {
            let (t, m) = BALLOON.lock().unwrap().clone();
            tray_balloon(hwnd, &t, &m);
            LRESULT(0)
        }
        WM_TRAY => {
            let ev = (lp.0 as u32) & 0xFFFF;
            if let Some(sh) = sh {
                if ev == WM_RBUTTONUP || ev == WM_CONTEXTMENU {
                    tray_menu(hwnd, sh);
                } else if ev == WM_LBUTTONDBLCLK || ev == WM_LBUTTONUP {
                    open_settings();
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            if let Some(sh) = sh {
                sh.quit.store(true, Ordering::SeqCst);
            }
            let mut n = nid(hwnd);
            n.uFlags = NIF_MESSAGE;
            let _ = Shell_NotifyIconW(NIM_DELETE, &n);
            PostQuitMessage(0);
            LRESULT(0)
        }
        m if m != 0 && m == TASKBAR_CREATED.load(Ordering::SeqCst) as u32 => {
            // Explorer se restartoval -> ikonu pridat znovu
            if let Some(sh) = sh {
                tray_add(hwnd, make_icon(), sh);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

// ---------------------------------------------------------------- okno Nastaveni
const ID_HK: usize = 101; // 101..=104 pole s klavesami
const ID_HKBTN: usize = 111; // 111..=114 tlacitka "Zmenit"
const ID_SECS: usize = 105;
const ID_LEAGUE: usize = 106;
const ID_AUTO: usize = 107;
const ID_CONV: usize = 108;
const ID_SAVE: usize = 120;
const ID_CLOSE: usize = 121;
const ID_CHECK: usize = 122;
const ID_STATUS: usize = 130;
const HK_LABELS: [&str; 4] = ["Tooltip pod kurzorem", "Hromadné ceny (stash, Angie)", "Pozastavit / spustit", "Ukončit program"];

struct Cap {
    idx: Option<usize>,
    armed: bool,
}
static CAP: Mutex<Cap> = Mutex::new(Cap { idx: None, armed: false });

fn ctl(parent: HWND, id: usize) -> HWND {
    unsafe { GetDlgItem(Some(parent), id as i32).unwrap_or_default() }
}

fn get_text(h: HWND) -> String {
    unsafe {
        let n = GetWindowTextLengthW(h) as usize;
        let mut buf = vec![0u16; n + 1];
        let got = GetWindowTextW(h, &mut buf) as usize;
        String::from_utf16_lossy(&buf[..got])
    }
}

fn set_text(h: HWND, s: &str) {
    let t = wide(s);
    unsafe {
        let _ = SetWindowTextW(h, PCWSTR(t.as_ptr()));
    }
}

fn dpi_scale() -> f32 {
    unsafe {
        let dc = GetDC(None);
        let d = GetDeviceCaps(Some(dc), LOGPIXELSY);
        ReleaseDC(None, dc);
        d.max(96) as f32 / 96.0
    }
}

fn open_settings() {
    unsafe {
        let existing = HWND(SETTINGS_WND.load(Ordering::SeqCst) as *mut c_void);
        if !existing.0.is_null() && IsWindow(Some(existing)).as_bool() {
            let _ = ShowWindow(existing, SW_SHOW);
            let _ = SetForegroundWindow(existing);
            return;
        }
        let hi = GetModuleHandleW(None).unwrap();
        let s = dpi_scale();
        let px = |v: i32| (v as f32 * s) as i32;
        let (ww, wh) = (px(560), px(470));
        let (sw, sh) = screen_size();
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("PoE2OverlaySettings"),
            w!("PoE2 Price Overlay – Nastavení"),
            WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
            (sw as i32 - ww) / 2,
            (sh as i32 - wh) / 2,
            ww,
            wh,
            None,
            None,
            Some(hi.into()),
            None,
        )
        .unwrap();
        SETTINGS_WND.store(hwnd.0 as isize, Ordering::SeqCst);
        let font = CreateFontW(-px(15), 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI"));
        let set = SH.get().unwrap().settings.lock().unwrap().clone();
        let mk = |class: PCWSTR, text: &str, style: WINDOW_STYLE, x: i32, y: i32, w_: i32, h_: i32, id: usize| -> HWND {
            let t = wide(text);
            let c = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                PCWSTR(t.as_ptr()),
                WS_CHILD | WS_VISIBLE | style,
                px(x),
                px(y),
                px(w_),
                px(h_),
                Some(hwnd),
                Some(HMENU(id as *mut c_void)),
                Some(hi.into()),
                None,
            )
            .unwrap();
            SendMessageW(c, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            c
        };
        let st = WINDOW_STYLE(0);
        let edit = WINDOW_STYLE(WS_BORDER.0 | WS_TABSTOP.0 | ES_AUTOHSCROLL as u32);
        let ro = WINDOW_STYLE(edit.0 | ES_READONLY as u32);
        let btn = WINDOW_STYLE(WS_TABSTOP.0 | BS_PUSHBUTTON as u32);
        let chk = WINDOW_STYLE(WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32);
        let hks = [&set.hotkey_tooltip, &set.hotkey_list, &set.hotkey_pause, &set.hotkey_quit];
        mk(w!("STATIC"), "Klávesy (klikni na „Změnit“ a stiskni novou klávesu; Esc = zrušit)", st, 16, 12, 520, 20, 0);
        for i in 0..4 {
            let y = 42 + i as i32 * 36;
            mk(w!("STATIC"), HK_LABELS[i], st, 16, y + 4, 230, 22, 0);
            mk(w!("EDIT"), hks[i], ro, 250, y, 170, 26, ID_HK + i);
            mk(w!("BUTTON"), "Změnit", btn, 430, y, 100, 26, ID_HKBTN + i);
        }
        mk(w!("STATIC"), "Štítky zmizí po (s)", st, 16, 200, 230, 22, 0);
        mk(w!("EDIT"), &format!("{}", set.badge_seconds), edit, 250, 196, 80, 26, ID_SECS);
        mk(w!("STATIC"), "Liga (prázdné = aktuální)", st, 16, 236, 230, 22, 0);
        mk(w!("EDIT"), &set.league, edit, 250, 232, 280, 26, ID_LEAGUE);
        let a = mk(w!("BUTTON"), "Automaticky aktualizovat program (kontrola každých 30 min)", chk, 16, 274, 520, 24, ID_AUTO);
        let c = mk(w!("BUTTON"), "Přepočítat velké ceny: Ex → Chaos → Div", chk, 16, 302, 520, 24, ID_CONV);
        SendMessageW(a, BM_SETCHECK, Some(WPARAM(set.auto_update as usize)), None);
        SendMessageW(c, BM_SETCHECK, Some(WPARAM(set.convert_units as usize)), None);
        let msg = SH.get().unwrap().update_msg.lock().unwrap().clone();
        mk(w!("STATIC"), &format!("Verze {}  {}", crate::VERSION, msg), st, 16, 338, 520, 22, ID_STATUS);
        mk(w!("BUTTON"), "Zkontrolovat aktualizace", btn, 16, 376, 200, 30, ID_CHECK);
        mk(w!("BUTTON"), "Uložit", btn, 340, 376, 90, 30, ID_SAVE);
        mk(w!("BUTTON"), "Zavřít", btn, 440, 376, 90, 30, ID_CLOSE);
        let _ = SetForegroundWindow(hwnd);
        SetTimer(Some(hwnd), 1, 40, None);
    }
}

fn stop_capture(hwnd: HWND) {
    let mut c = CAP.lock().unwrap();
    if let Some(i) = c.idx.take() {
        set_text(ctl(hwnd, ID_HKBTN + i), "Změnit");
    }
    CAPTURING.store(false, Ordering::SeqCst);
}

fn poll_capture(hwnd: HWND) {
    let (idx, armed) = {
        let c = CAP.lock().unwrap();
        (c.idx, c.armed)
    };
    let Some(i) = idx else { return };
    let mods = |vk: u32| matches!(vk, 0x10..=0x12 | 0xA0..=0xA5 | 0x5B | 0x5C);
    let any_down = (0x03u32..0xFF).any(|vk| down(vk));
    if !armed {
        if !any_down {
            CAP.lock().unwrap().armed = true; // pockat na uvolneni vsech klaves (klik na tlacitko)
        }
        return;
    }
    if down(0x1B) {
        stop_capture(hwnd);
        return;
    }
    for vk in 0x03u32..0xFF {
        if vk == 0x01 || vk == 0x02 || vk == 0x1B || mods(vk) || !down(vk) {
            continue;
        }
        if let Some(name) = vk_name(vk) {
            let mut s = String::new();
            if down(0x11) {
                s += "CTRL+";
            }
            if down(0x12) {
                s += "ALT+";
            }
            if down(0x10) {
                s += "SHIFT+";
            }
            s += &name;
            set_text(ctl(hwnd, ID_HK + i), &s);
            stop_capture(hwnd);
            return;
        }
    }
}

fn save_settings(hwnd: HWND) {
    let sh = SH.get().unwrap();
    let mut s = sh.settings.lock().unwrap().clone();
    let hk: Vec<String> = (0..4).map(|i| get_text(ctl(hwnd, ID_HK + i)).trim().to_uppercase()).collect();
    for k in &hk {
        if let Err(e) = parse_hotkey(k) {
            set_text(ctl(hwnd, ID_STATUS), &format!("Chyba: {e}"));
            return;
        }
    }
    for i in 0..4 {
        for j in (i + 1)..4 {
            if hk[i] == hk[j] {
                set_text(ctl(hwnd, ID_STATUS), &format!("Chyba: klávesa {} je použitá dvakrát", hk[i]));
                return;
            }
        }
    }
    let secs: f32 = get_text(ctl(hwnd, ID_SECS)).trim().replace(',', ".").parse().unwrap_or(8.0);
    let league = get_text(ctl(hwnd, ID_LEAGUE)).trim().to_string();
    let league_changed = league != s.league;
    s.hotkey_tooltip = hk[0].clone();
    s.hotkey_list = hk[1].clone();
    s.hotkey_pause = hk[2].clone();
    s.hotkey_quit = hk[3].clone();
    s.badge_seconds = secs.clamp(1.0, 120.0);
    s.league = league;
    unsafe {
        s.auto_update = SendMessageW(ctl(hwnd, ID_AUTO), BM_GETCHECK, None, None).0 == 1;
        s.convert_units = SendMessageW(ctl(hwnd, ID_CONV), BM_GETCHECK, None, None).0 == 1;
    }
    match s.save() {
        Ok(_) => {
            *sh.settings.lock().unwrap() = s;
            if league_changed {
                sh.refresh_now.store(true, Ordering::SeqCst);
            }
            set_text(ctl(hwnd, ID_STATUS), "Uloženo.");
            refresh_tray(sh);
        }
        Err(e) => set_text(ctl(hwnd, ID_STATUS), &format!("Uložení selhalo: {e}")),
    }
}

unsafe extern "system" fn settings_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let id = wp.0 & 0xFFFF;
            match id {
                i if (ID_HKBTN..ID_HKBTN + 4).contains(&i) => {
                    stop_capture(hwnd);
                    let idx = i - ID_HKBTN;
                    set_text(ctl(hwnd, i), "Stiskni klávesu…");
                    *CAP.lock().unwrap() = Cap { idx: Some(idx), armed: false };
                    CAPTURING.store(true, Ordering::SeqCst);
                }
                ID_SAVE => save_settings(hwnd),
                ID_CLOSE => {
                    stop_capture(hwnd);
                    let _ = DestroyWindow(hwnd);
                }
                ID_CHECK => {
                    if let Some(sh) = SH.get() {
                        *sh.update_msg.lock().unwrap() = "Kontroluji…".into();
                        sh.update_now.store(true, Ordering::SeqCst);
                        set_text(ctl(hwnd, ID_STATUS), "Kontroluji aktualizace…");
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_TIMER => {
            poll_capture(hwnd);
            LRESULT(0)
        }
        WM_CLOSE => {
            stop_capture(hwnd);
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(Some(hwnd), 1);
            SETTINGS_WND.store(0, Ordering::SeqCst);
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC => {
            // popisky bez sedeho pozadi
            let dc = HDC(wp.0 as *mut c_void);
            SetBkMode(dc, TRANSPARENT);
            LRESULT(GetSysColorBrush(COLOR_BTNFACE).0 as isize)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

// ---------------------------------------------------------------- hlavni smycka
/// Vytvori overlay + ikonu u hodin a bezi smycku zprav, dokud se program neukonci.
pub fn run(sh: Arc<Shared>, restarted: bool, show_settings: bool) -> bool {
    unsafe {
        let _ = SetProcessDPIAware();
        // jedna instance
        let mut waited = 0;
        loop {
            let m = CreateMutexW(None, false, w!("Local\\PoE2PriceOverlaySingle"));
            let exists = windows::Win32::Foundation::GetLastError() == ERROR_ALREADY_EXISTS;
            if m.is_ok() && !exists {
                std::mem::forget(m);
                break;
            }
            if restarted && waited < 16 {
                waited += 1;
                std::thread::sleep(std::time::Duration::from_millis(500));
                continue;
            }
            let _ = MessageBoxW(None, w!("Program už běží (ikona alchemy orbu u hodin)."), w!("PoE2 Price Overlay"), MB_OK | MB_ICONINFORMATION);
            return false;
        }
        let _ = SH.set(sh.clone());
        let hi = GetModuleHandleW(None).unwrap();
        TASKBAR_CREATED.store(RegisterWindowMessageW(w!("TaskbarCreated")) as i32, Ordering::SeqCst);

        let wc = WNDCLASSW { lpfnWndProc: Some(overlay_proc), hInstance: hi.into(), lpszClassName: w!("PoE2OverlayWnd"), ..Default::default() };
        RegisterClassW(&wc);
        let wc2 = WNDCLASSW {
            lpfnWndProc: Some(settings_proc),
            hInstance: hi.into(),
            lpszClassName: w!("PoE2OverlaySettings"),
            hbrBackground: GetSysColorBrush(COLOR_BTNFACE),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&wc2);

        let (sw, sh_) = screen_size();
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("PoE2OverlayWnd"),
            w!("PoE2 Price Overlay"),
            WS_POPUP,
            0,
            0,
            sw as i32,
            sh_ as i32,
            None,
            None,
            Some(hi.into()),
            None,
        )
        .unwrap();
        sh.overlay.store(hwnd.0 as isize, Ordering::SeqCst);
        let _ = SetLayeredWindowAttributes(hwnd, rgb(1, 1, 1), 0, LWA_COLORKEY);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        tray_add(hwnd, make_icon(), &sh);
        {
            let s = sh.settings.lock().unwrap();
            let m = format!("Běží. {} = tooltip, {} = hromadné ceny, {} = pauza, {} = konec. Pravé tlačítko na ikoně = nastavení.", s.hotkey_tooltip, s.hotkey_list, s.hotkey_pause, s.hotkey_quit);
            tray_balloon(hwnd, "PoE2 Price Overlay", &m);
        }

        if std::env::args().any(|a| a == "--demo") {
            let mut b = vec![Badge::new(300, 300, "1.49 Ex x?"), Badge::new(300, 400, "Orb of Alchemy: 17.3 Chaos")];
            b[0].small = true;
            let mut r2 = Badge::new(900, 500, "2.15 Div");
            r2.small = true;
            r2.right = true;
            b.push(r2);
            *sh.badges.lock().unwrap() = b;
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        if show_settings {
            open_settings();
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    sh.restart.load(Ordering::SeqCst)
}

pub fn default_settings_path_exists() -> bool {
    Settings::modified().is_some()
}
