"""
PoE2 price overlay - prototype (Windows, hra v okne bez ramecku / "Windowed Fullscreen")

Co dela:
  1) Kdyz chvili nehybes mysi a u kurzoru je tooltip itemu -> vedle nej ukaze cenu v Ex.
  2) Kdyz je otevrene okno Runeshape (runestone) -> ke kazdemu radku s nazvem pripise cenu.

Jak: snimek obrazovky -> OCR (Tesseract) -> nazev -> cena z poe.ninja.
Do hry nic neposila, nesahá do pameti, nenapodobuje klavesy ani mys.
Overlay je klikaci "pruhledne" okno, hra ho nevidi.

Spusteni:   python poe2_price_overlay.py
Ladeni:     python poe2_price_overlay.py --debug     (ulozi snimek + vypise co OCR vidi)
Klavesy:    viz HOTKEY_* v nastaveni (F6 tooltip, F7 seznam, F8 pauza, F10 konec)
"""
import ctypes
import difflib
import json
import re
import sys
import threading
import time
import queue
from pathlib import Path

# ------------------------------------------------------------------ NASTAVENI
LEAGUE = None                    # None = prvni liga z poe.ninja (aktualni challenge liga)
CONTACT = "tvuj@email.cz"        # poe.ninja chce popisny User-Agent s kontaktem
PRICE_TYPES = ["Currency", "Fragments", "Abyss", "UncutGems", "LineageSupportGems", "Essences",
               "SoulCores", "Idols", "Runes", "Ritual", "Expedition", "Delirium", "Breach",
               "Verisium", "Forgemarks"]
PRICE_REFRESH_S = 30 * 60        # poe.ninja se obnovuje cca hodinu, nepinkej castejs
# --- KLAVESY (uprav si podle sebe). Format: "F6", "X", "CTRL+F6", "ALT+Q", "XBUTTON1" (bocni tlacitko mysi),
#     "MBUTTON" (kolecko). Vyber klavesu, kterou hra nepouziva.
HOTKEY_TOOLTIP = "F6"            # 1 stisk = 1 sken tooltipu pod kurzorem
HOTKEY_LIST = "F7"               # 1 stisk = 1 sken celeho okna (Angie, runestone, seznamy)
HOTKEY_PAUSE = "F8"              # vypnout/zapnout program
HOTKEY_QUIT = "F10"              # ukoncit
BADGE_SECONDS = 8                # po jake dobe stitky samy zmizi (jen zobrazeni, nic se necte)
AUTO_MODE = False                # False = skenuje JEN na stisk klavesy. True = automaticky (porusuje pravidla GGG!)
HOVER_DELAY_S = 0.30             # jak dlouho musi mys stat, nez se skenuje tooltip
TOOLTIP_BOX = (900, 700)         # oblast kolem kurzoru, kde se hleda tooltip (sirka, vyska)
MIN_LIST_MATCHES = 3             # kolik ruznych znamych nazvu musi byt na obrazovce, aby se to brelo jako seznam
LIST_EVERY_S = 1.5               # jak casto se levne porovna obrazovka (OCR bezi jen pri zmene)
SIG_EPS = 3.0                    # citlivost na zmenu obrazovky (vyssi = mene OCR)
STOP_NAMES = {"verisium"}         # nazvy, ktere se nemaji nikdy zobrazovat (napr. nazev zony na mape)
MATCH_CUTOFF = 0.86              # prisnost shody nazvu (0-1)
TESSERACT_CMD = None             # None = najde sam (slozka tesseract vedle programu, pak Program Files)
# ----------------------------------------------------------------------------

APP_DIR = Path(sys.executable).parent if getattr(sys, "frozen", False) else Path(__file__).parent
BASE = "https://poe.ninja/poe2/api/economy"
UA = f"poe2-hover-price-prototype/0.1 (personal use; contact: {CONTACT})"
CACHE = APP_DIR / "prices_cache.json"


# ------------------------------------------------------------------ CENY
def _items_by_id(core):
    items = (core or {}).get("items") or []
    if isinstance(items, dict):
        items = [dict(v, id=v.get("id", k)) for k, v in items.items()]
    return {it.get("id"): it.get("name") or it.get("id") for it in items}


def parse_overview(data):
    """Vrati ({nazev_lower: primaryValue}, primary_id)."""
    core = data.get("core") or {}
    names = _items_by_id(core)
    names.update(_items_by_id({"items": data.get("items")}))
    out = {}
    for line in data.get("lines", []):
        name = names.get(line.get("id"), line.get("id"))
        val = line.get("primaryValue")
        if name and isinstance(val, (int, float)):
            out[str(name).lower()] = float(val)
    return out, str(core.get("primary", ""))


class Prices:
    def __init__(self):
        self.raw = {}          # nazev -> hodnota v primarni mene
        self.primary = ""
        self.ex_value = None   # kolik primarni meny stoji 1 Exalted
        self.names = []
        self.etags = {}
        self.updated = 0

    def load_cache(self):
        if CACHE.exists():
            try:
                d = json.loads(CACHE.read_text(encoding="utf-8"))
                self._set(d["raw"], d["primary"])
            except Exception:
                pass

    def _set(self, raw, primary):
        self.raw, self.primary = raw, primary
        if "exalted" in primary.lower():
            self.ex_value = 1.0
        else:
            self.ex_value = next((v for k, v in raw.items() if k.startswith("exalted orb")), None)
        self.names = list(raw)

    def refresh(self):
        import requests
        s = requests.Session()
        s.headers["User-Agent"] = UA
        league = LEAGUE
        if not league:
            r = s.get(f"{BASE}/leagues", timeout=15)
            r.raise_for_status()
            j = r.json()
            if isinstance(j, dict):
                j = next((v for v in j.values() if isinstance(v, list)), [])
            first = j[0]
            league = first if isinstance(first, str) else (first.get("id") or first.get("name"))
        raw, primary = dict(self.raw), self.primary
        for t in PRICE_TYPES:
            h = {}
            if t in self.etags:
                h["If-None-Match"] = self.etags[t]
            r = s.get(f"{BASE}/exchange/current/overview",
                      params={"league": league, "type": t}, headers=h, timeout=20)
            if r.status_code == 304:
                continue
            if r.status_code != 200:
                print(f"[ceny] {t}: HTTP {r.status_code}")
                continue
            self.etags[t] = r.headers.get("ETag", "")
            part, primary = parse_overview(r.json())
            raw.update(part)
            time.sleep(0.7)   # slusnost k poe.ninja
        self._set(raw, primary)
        self.updated = time.time()
        CACHE.write_text(json.dumps({"raw": raw, "primary": primary}), encoding="utf-8")
        print(f"[ceny] liga={league}, polozek={len(raw)}, primarni mena={primary}")

    def ex_of(self, name):
        v = self.raw.get(name)
        if v is None or not self.ex_value:
            return None
        return v / self.ex_value

    def fmt(self, name, count=1):
        ex = self.ex_of(name)
        if ex is None:
            v = self.raw.get(name)
            return None if v is None else f"{v:.3f} {self.primary}"
        def one(x):
            return f"{x:.2f} Ex" if x < 100 else f"{x:.0f} Ex"
        if count <= 1:
            return one(ex)
        total = ex * count
        txt = f"{one(ex)} x{count} = {one(total)}"
        if "divine" in self.primary.lower() and total >= 1 / self.ex_value:
            txt += f" ({total * self.ex_value:.2f} Div)"
        return txt


# ------------------------------------------------------------------ OCR + SHODA
ROMAN = {"i", "ii", "iii", "iv", "v"}


def norm(s):
    s = s.lower().replace("’", "'").replace("`", "'")
    s = re.sub(r"^\W*\d+\s*x\s+", "", s)          # "6x Armourer's ..." -> "armourer's ..."
    return re.sub(r"[^a-z0-9'.()…-]+", " ", s).strip()


def match_name(text, names, cutoff=MATCH_CUTOFF, one_word_exact=True):
    """Najde nazev v textu z OCR. Snese sum z ikon/poctu kusu na zacatku a rimske cislice (II, III)."""
    names = [n for n in names if n not in STOP_NAMES]
    match_name.score = 0.0
    t = norm(text)
    trunc = t.endswith("...") or t.endswith("…")
    t = t.rstrip(".… ")
    toks = [w for w in t.split() if w not in ROMAN]
    if len(" ".join(toks)) < 5:
        return None
    clean = " ".join(toks)
    # 1) presny nazev uvnitr textu (nejdelsi vyhrava: "greater exalted orb" pred "exalted orb")
    padded = f" {clean} "
    hits = [n for n in names if n not in STOP_NAMES and f" {n} " in padded and (" " in n or n == clean)]
    if hits:
        best = max(hits, key=len)
        match_name.score = 1.0 + 0.01 * len(best)
        return best
    # 2) priblizna shoda; zkusi i bez 1-2 uvodnich "smeti" slov
    best, best_r = None, cutoff
    for k in range(0, min(3, len(toks))):
        v = " ".join(toks[k:])
        if len(v) < 5:
            break
        if trunc:
            for n in names:
                r = difflib.SequenceMatcher(None, v, n[:len(v)]).ratio()
                if r >= best_r:
                    best, best_r = n, r
        else:
            for n in difflib.get_close_matches(v, names, 3, cutoff):
                r = difflib.SequenceMatcher(None, v, n).ratio()
                if r >= best_r:
                    best, best_r = n, r
        if best:
            break
    match_name.score = best_r if best else 0.0
    return best


def ocr_lines(img, scale=2, thr=None):
    """Vrati [(text, x, y, w, h)] v souradnicich puvodniho obrazku.
    thr=None: automaticky kontrast; thr=cislo: svetly text (jas > thr) na cerne, zbytek bile."""
    import pytesseract
    from PIL import ImageOps, ImageStat
    g = ImageOps.grayscale(img)
    if thr is not None:
        g = g.point(lambda v: 0 if v > thr else 255)
    else:
        if ImageStat.Stat(g).mean[0] < 128:           # svetly text na tmavem -> invertovat
            g = ImageOps.invert(g)
        g = ImageOps.autocontrast(g)
    g = g.resize((g.width * scale, g.height * scale))
    d = pytesseract.image_to_data(g, config="--psm 11", output_type=pytesseract.Output.DICT)
    lines = {}
    for i, w in enumerate(d["text"]):
        if not w.strip() or float(d["conf"][i]) < 30:
            continue
        k = (d["block_num"][i], d["par_num"][i], d["line_num"][i])
        x, y, ww, hh = (d[c][i] // scale for c in ("left", "top", "width", "height"))
        L = lines.setdefault(k, [[], x, y, x + ww, y + hh])
        L[0].append(w)
        L[1], L[2] = min(L[1], x), min(L[2], y)
        L[3], L[4] = max(L[3], x + ww), max(L[4], y + hh)
    return [(" ".join(w), x0, y0, x1 - x0, y1 - y0) for w, x0, y0, x1, y1 in lines.values()]


def ocr_tiles(img, scale=2, cols=4, rows=3, overlap=100, thrs=(None, 150)):
    """OCR po dlazdicich: cela obrazovka najednou cte hure nez mensi vyrezy."""
    W, H = img.size
    tw, th = W // cols, H // rows
    out = []
    for r in range(rows):
        for c in range(cols):
            x0, y0 = max(0, c * tw - overlap), max(0, r * th - overlap)
            x1, y1 = min(W, (c + 1) * tw + overlap), min(H, (r + 1) * th + overlap)
            tile = img.crop((x0, y0, x1, y1))
            for thr in thrs:                      # vic zpusobu predzpracovani = min vynechanych nazvu
                for text, x, y, w, h in ocr_lines(tile, scale, thr):
                    gx, gy = x + x0, y + y0
                    if not any(abs(gx - ax) < 12 and abs(gy - ay) < 12 and (t == text or len(t) >= len(text))
                               for t, ax, ay, _, _ in out):
                        out.append((text, gx, gy, w, h))
    return out


# ------------------------------------------------------------------ SKENERY
STACK_RE = re.compile(r"stack\s*size\W*(\d+)\s*/\s*\d+", re.I)


def _dist(cur, x, y, w, h):
    dx = max(x - cur[0], 0, cur[0] - (x + w))
    dy = max(y - cur[1], 0, cur[1] - (y + h))
    return (dx * dx + dy * dy) ** 0.5


def scan_tooltip(img, ox, oy, prices, debug=False, cur=None):
    """Dve veci podle toho, kde je kurzor:
    - radek seznamu (Angie): uzky pruh kolem kurzoru -> nazev pod kurzorem, stitek ZA nazvem,
    - tooltip (inventar/stash): hlavicka + 'Stack Size: N/M' -> stitek NAD tooltipem.
    cur = kurzor v souradnicich snimku."""
    lines = ocr_lines(img)
    count = 1
    for text, x, y, tw, th in lines:
        m = STACK_RE.search(text)
        if m:
            count = int(m.group(1))
    # 1) radek pod kurzorem (jen kdyz neni videt 'Stack Size', tj. nejde o tooltip stackovatelneho itemu)
    if cur and count == 1:
        sx0, sy0 = max(0, cur[0] - 300), max(0, cur[1] - 45)
        strip = img.crop((sx0, sy0, min(img.width, cur[0] + 300), min(img.height, cur[1] + 45)))
        best = None
        for sc, thr in ((3, None), (2, None), (3, 150), (3, 120)):
            for text, x, y, tw, th in ocr_lines(strip, sc, thr):
                name = match_name(text, prices.names)
                if debug:
                    print(f"[radek x{sc} thr={thr}] {text!r} -> {name}")
                if name:
                    d = _dist((cur[0] - sx0, cur[1] - sy0), x, y, tw, th)
                    if d <= 70 and (best is None or d < best[0]):
                        best = (d, name, x + sx0, y + sy0, tw, th)
            if best:
                break
        if best:
            _, name, x, y, tw, th = best
            return (ox + x + tw + 10, oy + y - 2, prices.fmt(name))
    # 2) tooltip: hlavicka je nejvyssi nalezeny nazev
    matches = []
    for text, x, y, tw, th in lines:
        name = match_name(text, prices.names)
        if debug:
            print(f"[tooltip] {text!r} -> {name}")
        if name:
            matches.append((name, x, y, tw, th))
    if not matches:
        return None
    name, x, y, tw, th = min(matches, key=lambda m: m[2])
    return (ox + x, oy + y - 34, prices.fmt(name, count))


def scan_list(img, ox, oy, prices, debug=False):
    """Okno se seznamem (Angie, runestone...): kdyz je na obrazovce >= MIN_LIST_MATCHES
    ruznych nazvu, ke kazdemu pripise cenu. Vrati [(x, y, text)]."""
    lines = sorted(ocr_tiles(img), key=lambda l: (l[2], l[1]))
    cands, used = [], set()        # (skore, nazev, x_zacatku, y, x_konce)
    for i, (text, x, y, tw, th) in enumerate(lines):
        name = match_name(text, prices.names)
        if name:
            used.add(i)
            cands.append((match_name.score, name, x, y, x + tw))
    # dvouradkove nazvy ("Greater Orb of" / "II Augmentation")
    for i, (t1, x1, y1, w1, h1) in enumerate(lines):
        if i in used:
            continue
        for j in range(i + 1, min(i + 8, len(lines))):
            t2, x2, y2, w2, h2 = lines[j]
            if j in used or not (y1 + h1 - 3 <= y2 <= y1 + h1 + h1) or abs(x2 - x1) > 45:
                continue
            name = match_name(t1 + " " + t2, prices.names, 0.92)
            if name:
                used.update((i, j))
                cands.append((match_name.score, name, x2, y2, x2 + w2))
                break
    # nejlepsi skore vyhrava; kandidat na stejnem miste jako uz prijaty se zahodi
    accepted = []
    for sc, name, x, y, xe in sorted(cands, key=lambda c: -c[0]):
        if any(abs(x - a[2]) < 70 and abs(y - a[3]) < 16 for a in accepted):
            continue
        if sc < 1.0 and any(a[1] == name and a[0] >= 1.0 for a in accepted):
            continue                      # nejista shoda jmena, ktere uz mame jistě jinde
        accepted.append((sc, name, x, y, xe))
        if debug:
            print(f"[seznam] {name} ({sc:.2f}) @ {x},{y}")
    seen = {a[1] for a in accepted}
    if len(seen) < MIN_LIST_MATCHES:
        return []
    return [(ox + xe + 10, oy + y - 2, prices.fmt(name)) for sc, name, x, y, xe in accepted]


user32 = ctypes.windll.user32 if sys.platform == "win32" else None


class POINT(ctypes.Structure):
    _fields_ = [("x", ctypes.c_long), ("y", ctypes.c_long)]


def cursor():
    p = POINT()
    user32.GetCursorPos(ctypes.byref(p))
    return p.x, p.y


VK = {"CTRL": 0x11, "ALT": 0x12, "SHIFT": 0x10, "SPACE": 0x20, "TAB": 0x09, "ENTER": 0x0D,
      "MBUTTON": 0x04, "XBUTTON1": 0x05, "XBUTTON2": 0x06}
VK.update({f"F{i}": 0x6F + i for i in range(1, 13)})


def parse_hotkey(spec):
    keys = []
    for part in spec.upper().replace(" ", "").split("+"):
        if part in VK:
            keys.append(VK[part])
        elif len(part) == 1 and part.isalnum():
            keys.append(ord(part))
        else:
            sys.exit(f"Neznama klavesa v nastaveni: {part!r}")
    return keys


def is_down(keys):
    return all(user32.GetAsyncKeyState(k) & 0x8000 for k in keys)


class Edge:
    """True jen v okamziku stisku (ne dokud je klavesa drzena)."""
    def __init__(self, spec):
        self.keys, self.was = parse_hotkey(spec), False

    def pressed(self):
        now = is_down(self.keys)
        hit = now and not self.was
        self.was = now
        return hit


class Scanner(threading.Thread):
    def __init__(self, prices, out_q, debug=False):
        super().__init__(daemon=True)
        self.prices, self.q, self.debug = prices, out_q, debug
        self.paused = False
        self.tooltip, self.listing = [], []
        self.t_tooltip = self.t_listing = 0

    def push(self):
        self.q.put(self.tooltip + self.listing)

    def grab(self, sct, box):
        from PIL import Image
        shot = sct.grab(box)
        return Image.frombytes("RGB", shot.size, shot.rgb)

    def do_tooltip(self, sct, mon):
        pos = cursor()
        w, h = TOOLTIP_BOX
        box = {"left": max(mon["left"], pos[0] - w // 2), "top": max(mon["top"], pos[1] - h // 2),
               "width": w, "height": h}
        hit = scan_tooltip(self.grab(sct, box), box["left"], box["top"], self.prices, self.debug,
                           (pos[0] - box["left"], pos[1] - box["top"]))
        self.tooltip = [hit] if hit else []
        self.t_tooltip = time.time()
        self.push()
        return pos

    def do_list(self, sct, mon):
        self.listing = scan_list(self.grab(sct, mon), mon["left"], mon["top"], self.prices, self.debug)
        self.t_listing = time.time()
        self.push()

    def run(self):
        import mss
        sct = getattr(mss, "MSS", None) or mss.mss
        sct = sct()
        mon = sct.monitors[1]
        k_tip, k_list = Edge(HOTKEY_TOOLTIP), Edge(HOTKEY_LIST)
        k_pause, k_quit = Edge(HOTKEY_PAUSE), Edge(HOTKEY_QUIT)
        shown_pos = None
        last_pos, moved_at, scanned_pos = cursor(), time.time(), None
        last_list, prev_sig, scanned_sig = 0, None, None
        while True:
            time.sleep(0.04)
            if k_quit.pressed():
                print("[konec]")
                import os
                os._exit(0)
            if k_pause.pressed():
                self.paused = not self.paused
                print("[pauza]" if self.paused else "[bezi]")
                self.tooltip, self.listing = [], []
                self.push()
            tip, lst = k_tip.pressed(), k_list.pressed()   # vzdy projit (kvuli hranam)
            if self.paused:
                continue
            if time.time() - self.prices.updated > PRICE_REFRESH_S:
                try:
                    self.prices.refresh()
                except Exception as e:
                    print("[ceny] chyba:", e)
                    self.prices.updated = time.time() - PRICE_REFRESH_S + 60
            if not self.prices.names:
                continue

            now = time.time()
            # stitky mizi samy po case / pri pohybu mysi (jen zobrazeni)
            pos = cursor()
            if self.tooltip and shown_pos and abs(pos[0] - shown_pos[0]) + abs(pos[1] - shown_pos[1]) > 12:
                self.tooltip = []
                self.push()
            if self.tooltip and now - self.t_tooltip > BADGE_SECONDS:
                self.tooltip = []
                self.push()
            if self.listing and now - self.t_listing > BADGE_SECONDS:
                self.listing = []
                self.push()

            if tip:
                time.sleep(0.15)   # nech hru vykreslit tooltip
                shown_pos = self.do_tooltip(sct, mon)
            if lst:
                self.do_list(sct, mon)

            if AUTO_MODE:
                if abs(pos[0] - last_pos[0]) + abs(pos[1] - last_pos[1]) > 4:
                    last_pos, moved_at = pos, now
                if now - moved_at >= HOVER_DELAY_S and scanned_pos != last_pos:
                    scanned_pos = last_pos
                    shown_pos = self.do_tooltip(sct, mon)
                if now - last_list >= LIST_EVERY_S:
                    last_list = now
                    img = self.grab(sct, mon)
                    sig = img.convert("L").resize((48, 27)).tobytes()
                    stable = prev_sig is not None and _sig_diff(sig, prev_sig) < SIG_EPS
                    changed = scanned_sig is None or _sig_diff(sig, scanned_sig) >= SIG_EPS
                    prev_sig = sig
                    if stable and changed:
                        scanned_sig = sig
                        self.do_list(sct, mon)


def _sig_diff(a, b):
    return sum(abs(x - y) for x, y in zip(a, b)) / len(a)


# ------------------------------------------------------------------ OVERLAY
def run_overlay(out_q):
    import tkinter as tk
    root = tk.Tk()
    root.overrideredirect(True)
    sw, sh = root.winfo_screenwidth(), root.winfo_screenheight()
    root.geometry(f"{sw}x{sh}+0+0")
    key = "#010101"
    root.config(bg=key)
    root.attributes("-topmost", True, "-transparentcolor", key)
    cv = tk.Canvas(root, bg=key, highlightthickness=0)
    cv.pack(fill="both", expand=True)
    root.update_idletasks()
    # klikani skrz okno (hra dostane vsechny kliky)
    hwnd = user32.GetParent(root.winfo_id()) or root.winfo_id()
    GWL_EXSTYLE, LAYERED, TRANSPARENT, TOOLWINDOW = -20, 0x80000, 0x20, 0x80
    st = user32.GetWindowLongW(hwnd, GWL_EXSTYLE)
    user32.SetWindowLongW(hwnd, GWL_EXSTYLE, st | LAYERED | TRANSPARENT | TOOLWINDOW)

    def tick():
        try:
            badges = None
            while True:
                badges = out_q.get_nowait()
        except queue.Empty:
            pass
        if badges is not None:
            cv.delete("all")
            for x, y, text in badges:
                if not text:
                    continue
                t = cv.create_text(x + 6, y + 3, text=text, anchor="nw", fill="#ffd54a",
                                   font=("Segoe UI", 12, "bold"))
                x0, y0, x1, y1 = cv.bbox(t)
                r = cv.create_rectangle(x0 - 5, y0 - 2, x1 + 5, y1 + 2, fill="#111111", outline="#c8a24a")
                cv.tag_raise(t, r)
        root.after(60, tick)

    tick()
    root.mainloop()


# ------------------------------------------------------------------ MAIN
def test_image(path):
    """python poe2_price_overlay.py --image screenshot.png  -> vypise, co by se zobrazilo"""
    import pytesseract
    from PIL import Image
    pytesseract.pytesseract.tesseract_cmd = find_tesseract()
    prices = Prices()
    prices.load_cache()
    if not prices.names:
        prices.refresh()
    img = Image.open(path).convert("RGB")
    print("--- jako tooltip:", scan_tooltip(img, 0, 0, prices, True))
    print("--- jako seznam:", scan_list(img, 0, 0, prices, True))


def find_tesseract():
    for p in (TESSERACT_CMD, APP_DIR / "tesseract" / "tesseract.exe",
              r"C:\Program Files\Tesseract-OCR\tesseract.exe",
              r"C:\Program Files (x86)\\Tesseract-OCR\tesseract.exe"):
        if p and Path(p).exists():
            return str(p)
    return "tesseract"


def setup_logging():
    """Bez konzole (exe / pythonw) jde vystup do poe2_overlay.log vedle programu."""
    if sys.stdout is None or "--log" in sys.argv or getattr(sys, "frozen", False):
        f = open(APP_DIR / "poe2_overlay.log", "a", encoding="utf-8", buffering=1)
        sys.stdout = sys.stderr = f
        print("\n=== start", time.strftime("%Y-%m-%d %H:%M:%S"))


def main():
    setup_logging()
    if "--image" in sys.argv:
        return test_image(sys.argv[sys.argv.index("--image") + 1])
    debug = "--debug" in sys.argv
    if sys.platform != "win32":
        sys.exit("Tento prototyp je pro Windows.")
    user32.SetProcessDPIAware()
    import pytesseract
    pytesseract.pytesseract.tesseract_cmd = find_tesseract()

    if not ctypes.windll.kernel32.CreateMutexW(None, False, "Local\\PoE2PriceOverlaySingle") or ctypes.GetLastError() == 183:
        print("Uz bezi jina instance (F10 ji ukonci).")
        return
    prices = Prices()
    prices.load_cache()
    out_q = queue.Queue()
    Scanner(prices, out_q, debug).start()
    print(f"Bezi. Tooltip: {HOTKEY_TOOLTIP}, seznam: {HOTKEY_LIST}, pauza: {HOTKEY_PAUSE}, konec: {HOTKEY_QUIT}. "
          "Hru nech v rezimu Windowed Fullscreen.")
    run_overlay(out_q)


if __name__ == "__main__":
    main()
