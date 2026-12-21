"""
PoE2 price overlay - prototype (Windows, hra v okne bez ramecku / "Windowed Fullscreen")

Co dela:
  1) Kdyz chvili nehybes mysi a u kurzoru je tooltip itemu -> vedle nej ukaze cenu v Ex.
  2) Kdyz je otevrene okno Runeshape (runestone) -> ke kazdemu radku s nazvem pripise cenu.

Jak: snimek obrazovky -> OCR (Tesseract) -> nazev -> cena z poe.ninja.
F7 (hromadne ceny): ve stashi/inventari se najdou policka, poznaji se podle ikon z poe.ninja (stahnou se
jednou do slozky ninja_icons) a pocet kusu se precte z rohu policka; v okne Angie "I have" se cte text.
Do hry nic neposila, nesahá do pameti, nenapodobuje klavesy ani mys.
Overlay je klikaci "pruhledne" okno, hra ho nevidi.

Spusteni:   python poe2_price_overlay.py
Ladeni:     python poe2_price_overlay.py --debug     (ulozi snimek + vypise co OCR vidi)
Klavesy:    viz HOTKEY_* v nastaveni (F6 tooltip, F7 seznam, F8 pauza, F10 konec)
"""
import ctypes
import difflib
import json
import os
import re
import sys
import threading
import time
import queue
from pathlib import Path

os.environ.setdefault("OMP_THREAD_LIMIT", "1")   # kazdy Tesseract jen 1 vlakno -> vic jich bezi najednou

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
    parse_overview.images = {}          # nazev -> URL ikony (pro rozpoznani ve stashi)
    for it in (core.get("items") or []) + (data.get("items") or []):
        if isinstance(it, dict) and it.get("name") and it.get("image"):
            parse_overview.images[str(it["name"]).lower()] = it["image"]
    return out, str(core.get("primary", ""))


class Prices:
    def __init__(self):
        self.raw = {}          # nazev -> hodnota v primarni mene
        self.primary = ""
        self.ex_value = None   # kolik primarni meny stoji 1 Exalted
        self.names = []
        self.images = {}       # nazev -> URL ikony
        self.etags = {}
        self.updated = 0

    def load_cache(self):
        if CACHE.exists():
            try:
                d = json.loads(CACHE.read_text(encoding="utf-8"))
                self._set(d["raw"], d["primary"])
                self.images = d.get("images", {})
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
            self.images.update(parse_overview.images)
            time.sleep(0.7)   # slusnost k poe.ninja
        self._set(raw, primary)
        self.updated = time.time()
        CACHE.write_text(json.dumps({"raw": raw, "primary": primary, "images": self.images}), encoding="utf-8")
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
ROMAN = {"i", "ii", "iii", "iv", "v", "il", "ll", "l", "lll"}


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
    from concurrent.futures import ThreadPoolExecutor
    W, H = img.size
    tw, th = W // cols, H // rows
    jobs = []
    for r in range(rows):
        for c in range(cols):
            x0, y0 = max(0, c * tw - overlap), max(0, r * th - overlap)
            x1, y1 = min(W, (c + 1) * tw + overlap), min(H, (r + 1) * th + overlap)
            tile = img.crop((x0, y0, x1, y1))
            for thr in thrs:                      # vic zpusobu predzpracovani = min vynechanych nazvu
                jobs.append((tile, x0, y0, thr))
    # Tesseract je samostatny proces -> vsechny dlazdice se ctou najednou (drive jedna po druhe = ~10 s)
    with ThreadPoolExecutor(max_workers=min(12, os.cpu_count() or 4)) as ex:
        results = list(ex.map(lambda j: ocr_lines(j[0], scale, j[3]), jobs))
    out = []
    for (_, x0, y0, _), lines in zip(jobs, results):
        for text, x, y, w, h in lines:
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
            cands.append((match_name.score, name, x, y, x + tw, th, False))
    # dvouradkove nazvy ("Greater Orb of" / "II Augmentation")
    for i, (t1, x1, y1, w1, h1) in enumerate(lines):
        if i in used:
            continue
        for j in range(i + 1, min(i + 16, len(lines))):
            t2, x2, y2, w2, h2 = lines[j]
            if j in used or not (y1 + h1 - 3 <= y2 <= y1 + h1 + h1) or abs(x2 - x1) > 110:
                continue
            name = match_name(t1 + " " + t2, prices.names, 0.88)
            if name:
                used.update((i, j))
                cands.append((match_name.score, name, x2, y2, x2 + w2, h2, True))
                break
    # nejlepsi skore vyhrava; kandidat na stejnem miste jako uz prijaty se zahodi
    accepted = []
    for sc, name, x, y, xe, th, two in sorted(cands, key=lambda c: -c[0]):
        if any(abs(x - a[2]) < 70 and abs(y - a[3]) < 16 for a in accepted):
            continue
        if any(a[1] == name and abs(x - a[2]) < 140 and abs(y - a[3]) < 32 for a in accepted):
            continue                      # stejny nazev v teze bunce (prekryv dlazdic)
        if sc < 1.0 and any(a[1] == name and a[0] >= 1.0 for a in accepted):
            continue                      # nejista shoda jmena, ktere uz mame jistě jinde
        accepted.append((sc, name, x, y, xe, th, two))
        if debug:
            print(f"[seznam] {name} ({sc:.2f}) @ {x},{y}")
    seen = {a[1] for a in accepted}
    if len(seen) < MIN_LIST_MATCHES:
        return [], []
    # Stitek se dava do praveho dolniho rohu bunky (pod nazev), ne za nazev - tam prekryval sousedni sloupec.
    cols = []                                 # x zacatku sloupcu
    for x in sorted(a[2] for a in accepted):
        if not cols or x - cols[-1] > 60:
            cols.append(x)
    pitch = (cols[-1] - cols[0]) / (len(cols) - 1) if len(cols) > 1 else 213

    def cell_right(x):
        c = min(cols, key=lambda v: abs(v - x))
        nxt = [v for v in cols if v > c + 100]
        return (nxt[0] if nxt else c + pitch) - 50

    # jednoradkovy nazev: stitek pod nim; dvouradkovy: vpravo mezi radky (nazvy jsou kratke, misto je)
    badges = [(ox + cell_right(x), oy + (y - 7 if two else y + th + 1), prices.fmt(name), "small", "r")
              for sc, name, x, y, xe, th, two in accepted]
    return badges, []


# ------------------------------------------------------------------ IKONY (stash, inventar)
# Ve stashi jsou jen ikony bez nazvu. Ikony vsech itemu se jednou stahnou z poe.ninja (slozka ninja_icons),
# na obrazovce se najdou policka s itemem (tmave modre pozadi) a kazde se porovna se vsemi ikonami.
# Pocet kusu se precte z leveho horniho rohu policka, rimska cislice (II/III) rozlisi Greater/Perfect.
NINJA_DIR = APP_DIR / "ninja_icons"
CELL = 50                         # velikost policka stashe v px (pri rozliseni hry 1920x1080)
ICON_PX = 46                      # velikost ikony uvnitr policka
SIM_SURE, SIM_MIN = 0.85, 0.75    # podobnost ikony: nad SURE jiste, pod MIN se nezobrazuje
MIN_CELLS = 3                     # kolik policek musi byt nalezeno, aby to bral jako stash
STASH_REGIONS = ((0.0, 0.11, 0.335, 0.68), (0.675, 0.52, 1.0, 0.80))   # stash vlevo, inventar vpravo
NAVY = (31, 8, 7)                 # BGR barva pozadi policka s itemem


def _icon_file(url):
    return re.sub(r"[^a-z0-9]+", "_", url.split("/poe2/")[-1].lower()).strip("_") + ".webp"


def _desc(patch):
    """Popis ikony pro porovnani: maly rozmazany obrazek bez prumerne barvy, normalizovany."""
    import cv2
    import numpy as np
    p = patch.copy()
    p[0:17, 0:34] = NAVY              # misto, kde je pocet kusu
    p[28:, 30:] = NAVY                # misto, kde je rimska cislice
    p = cv2.resize(p, (24, 24), interpolation=cv2.INTER_AREA).astype(np.float32)
    p = cv2.GaussianBlur(p, (3, 3), 0)
    v = (p - p.mean(axis=(0, 1), keepdims=True)).ravel()
    n = np.linalg.norm(v)
    return v / n if n > 1e-6 else v


class IconBank:
    def __init__(self):
        self.names, self.keys, self.groups, self.mat = [], [], {}, None
        self.ready = False
        self.busy = False
        self.lock = threading.Lock()

    def sync(self, images):
        """Stahne chybejici ikony (jednou, slusne po jedne) a postavi porovnavaci matici."""
        self.busy = True
        try:
            import requests
            NINJA_DIR.mkdir(exist_ok=True)
            s = requests.Session()
            s.headers["User-Agent"] = UA
            for url in sorted(set(images.values())):
                p = NINJA_DIR / _icon_file(url)
                if p.exists():
                    continue
                try:
                    r = s.get(url, timeout=20)
                    if r.status_code == 200:
                        p.write_bytes(r.content)
                    time.sleep(0.05)
                except Exception as e:
                    print("[ikony] stazeni selhalo:", e)
                    break
            self.build(images)
        except Exception as e:
            print("[ikony] chyba:", e)
        finally:
            self.busy = False

    def build(self, images):
        import numpy as np
        from PIL import Image
        names, keys, vecs, seen = [], [], [], {}
        for name, url in images.items():
            p = NINJA_DIR / _icon_file(url)
            if not p.exists():
                continue
            if url not in seen:
                try:
                    im = Image.open(p).convert("RGBA").resize((ICON_PX, ICON_PX), Image.LANCZOS)
                    a = np.array(im).astype(np.float32)
                    al = a[..., 3:4] / 255.0
                    comp = a[..., :3][..., ::-1] * al + np.array(NAVY, np.float32) * (1 - al)
                    seen[url] = _desc(comp.astype(np.uint8))
                except Exception:
                    seen[url] = None
            if seen[url] is None:
                continue
            names.append(name)
            keys.append(url)
            vecs.append(seen[url])
        groups = {}
        for i, k in enumerate(keys):
            groups.setdefault(k, []).append(i)
        with self.lock:
            self.names, self.keys, self.groups = names, keys, groups
            self.mat = np.stack(vecs) if vecs else None
            self.ready = self.mat is not None
        print(f"[ikony] pripraveno: {len(names)} nazvu, {len(groups)} ruznych ikon")


_RINGS = {}


def _ring_tpl(s, band=4, grow=4):
    """Sablona policka: +1 na vnitrnim prstenci (okraj policka, kde je vzdy tmave modre pozadi),
    -1 na prstenci tesne kolem policka (mezera mezi policky) -> ostre ukotveni na presnou polohu."""
    import numpy as np
    t = _RINGS.get(s)
    if t is None:
        n = s + 2 * grow
        inside = np.zeros((n, n), np.float32)
        inside[grow:grow + s, grow:grow + s] = 1
        core = np.zeros((n, n), np.float32)
        core[grow + band:grow + s - band, grow + band:grow + s - band] = 1
        ring_in, ring_out = inside - core, 1 - inside
        t = ring_in / ring_in.sum() - ring_out / ring_out.sum()
        _RINGS[s] = t
    return t


def _navy_mask(bgr):
    import numpy as np
    s = bgr.astype(np.int16)
    b, g, r = s[..., 0], s[..., 1], s[..., 2]
    return ((r <= 16) & (g <= 18) & (b >= 20) & (b <= 52) & ((b - r) >= 14)).astype(np.float32)


def find_cells(bgr, region, thr=0.26):
    """Leve horni rohy policek s itemem [(x, y)] v souradnicich snimku. Policko ma tmave modre pozadi;
    umeni ikony zakryva stred, ale okraj zustava modry -> hleda se podle okraje (sablona s prstencem)."""
    import cv2
    import numpy as np
    x0, y0, x1, y1 = region
    m = _navy_mask(bgr[y0:y1, x0:x1])
    found = []
    for s in (49, 50, 51):
        res = cv2.matchTemplate(m, _ring_tpl(s), cv2.TM_CCORR)
        ys, xs = np.nonzero(res >= thr)
        found += [(float(res[py, px]), int(px + x0 + 4), int(py + y0 + 4)) for py, px in zip(ys, xs)]
    found.sort(key=lambda f: -f[0])
    cells = []
    for sc, x, y in found:
        if all((x - a[0]) ** 2 + (y - a[1]) ** 2 > 40 ** 2 for a in cells):   # policka jsou od sebe >= 58 px
            cells.append((x, y))
    return cells


def count_marks(cell):
    """Pocet rimskych cislic (I / II / III) v pravem dolnim rohu policka."""
    c = cell[28:48, 32:49]
    cols = (c.min(axis=2) >= 190).sum(axis=0) >= 4
    runs, prev = 0, False
    for v in cols:
        if v and not prev:
            runs += 1
        prev = bool(v)
    return runs


DIGIT_ROWS = {                    # sablony cislic 8x12 (urovne 0-9), pocitane z obrazku hry
    "0": ["00059600", "06789860", "58544585", "99300399", "97200279", "91000019", "91011019", "97211019", "99311269", "99311399", "79422497", "08999980"],
    "1": ["99999999", "33599999", "00399999", "00399999", "00399999", "00399999", "00399999", "00399999", "00399999", "00399999", "00399999", "00399999"],
    "2": ["05890000", "78997750", "86449960", "52009960", "00009960", "00009960", "00009300", "00279300", "03694101", "37860001", "99722222", "99999999"],
    "3": ["04997000", "89999888", "96223999", "21002999", "00056963", "00079975", "00046999", "00002999", "00002999", "00002999", "11112998", "99999940"],
    "4": ["00004600", "00059600", "00589601", "00699600", "05479600", "08359600", "45159600", "94379733", "99999997", "77789960", "00059600", "22159601"],
    "5": ["99999999", "96222222", "95000000", "97444410", "77799952", "00079999", "00002999", "22202999", "22202999", "11102999", "12223987", "78999940"],
    "6": ["00059980", "07895398", "08951022", "79410000", "99346640", "99656985", "99622699", "99300399", "99311399", "79410397", "08941380", "08999980"],
    "7": ["99999999", "11113999", "00002999", "00002964", "00035940", "00079730", "01287000", "03886000", "14931024", "67920146", "99921420", "97411444"],
    "8": ["01688710", "17844870", "89411480", "89313770", "38767720", "03799600", "04479840", "48337984", "97203799", "93101497", "89314980", "08999860"],
    "9": ["00055000", "08999980", "99304980", "99300399", "99300399", "99300399", "99999999", "00695399", "00004980", "00004980", "99999600", "08995000"],
}

_DIGITS = {}


def _digit_templates():
    import numpy as np
    if not _DIGITS:
        for d, rs in DIGIT_ROWS.items():
            _DIGITS[d] = np.array([[int(c) / 9.0 for c in r] for r in rs], np.float32)
    return _DIGITS


def read_count(cell):
    """Pocet kusu z leveho horniho rohu policka. Cisla jsou ciste bila -> rozdeli se na jednotlive cislice
    a kazda se porovna se sablonami (rychlejsi a presnejsi nez OCR). None = neprecteno."""
    import cv2
    import numpy as np
    tpl = _digit_templates()
    b = (cell[0:20, 0:46].min(axis=2) >= 140).astype(np.uint8)
    n, _, stats, _ = cv2.connectedComponentsWithStats(b, 8)
    comps = []
    for i in range(1, n):
        x, y, w, h, a = stats[i]
        if 8 <= h <= 14 and 2 <= w <= 10 and a >= 8 and y <= 8:
            comps.append((int(x), int(w), b[y:y + h, x:x + w]))
    text, end = "", None
    for x, w, bm in sorted(comps, key=lambda c: c[0]):
        if (end is None and x > 14) or (end is not None and x - end > 5):
            break                                 # cislice jdou tesne za sebou od leveho okraje
        s = cv2.resize(bm.astype(np.float32) * 255, (8, 12), interpolation=cv2.INTER_AREA) / 255.0
        dist = {d: float(np.abs(t - s).sum()) for d, t in tpl.items()}
        d = min(dist, key=dist.get)
        if dist[d] > 27:                          # nepodoba se zadne cislici -> odlesk v umeni ikony
            break
        text += d
        end = x + w
    return int(text) if text else None



def _tier(name):
    return 3 if name.startswith("perfect ") else 2 if name.startswith("greater ") else 0


def _ex_txt(x):
    return f"{x:.2f} Ex" if x < 100 else f"{x:.0f} Ex"


def scan_stash(img, ox, oy, prices, bank, debug=False):
    """Policka stashe / inventare -> [(x, y, text, 'small')]. [] = zadny stash na obrazovce."""
    import cv2
    import numpy as np
    from concurrent.futures import ThreadPoolExecutor
    if not bank.ready:
        return None
    bgr = cv2.cvtColor(np.array(img), cv2.COLOR_RGB2BGR)
    H, W = bgr.shape[:2]
    cells = []
    for a, b, c, d in STASH_REGIONS:
        cells += find_cells(bgr, (int(a * W), int(b * H), int(c * W), int(d * H)))
    cells = [(x, y) for x, y in cells if x + CELL <= W and y + CELL <= H]
    if debug:
        print(f"[stash] policek: {len(cells)}")
    if len(cells) < MIN_CELLS:
        return []
    pad = (CELL - ICON_PX) // 2
    hits = []
    for x, y in cells:
        patch = bgr[y + pad:y + pad + ICON_PX, x + pad:x + pad + ICON_PX]
        sims = bank.mat @ _desc(patch)
        i = int(np.argmax(sims))
        if sims[i] >= SIM_MIN:
            hits.append((x, y, i, float(sims[i])))
    crops = [bgr[y:y + CELL, x:x + CELL] for x, y, _, _ in hits]
    with ThreadPoolExecutor(max_workers=min(12, os.cpu_count() or 4)) as ex:
        counts = list(ex.map(read_count, crops))
    out, vis = [], (bgr.copy() if debug else None)
    for (x, y, i, sim), cell, cnt in zip(hits, crops, counts):
        group = [bank.names[j] for j in bank.groups[bank.keys[i]]]
        marks = count_marks(cell)
        want = 3 if marks >= 3 else 2 if marks == 2 else 0
        pick = [n for n in group if _tier(n) == want] or group
        units = sorted(u for u in (prices.ex_of(n) for n in pick) if u is not None)
        if not units:
            continue
        n = cnt or 1
        if len(units) > 1 and units[-1] > units[0] * 1.15:          # stejna ikona, ruzne nazvy
            txt = f"~{_ex_txt(units[0] * n)} - {_ex_txt(units[-1] * n)}"
        else:
            total = units[0] * n
            txt = _ex_txt(total) + ("" if cnt else " x?")
            if "divine" in prices.primary.lower() and total * prices.ex_value >= 1:
                txt += f" ({total * prices.ex_value:.2f} Div)"
            if sim < SIM_SURE:
                txt = "~" + txt
        out.append((ox + x, oy + y + CELL - 17, txt, "small"))
        if debug:
            print(f"[stash] {x},{y} {pick[0]} sim={sim:.2f} marks={marks} pocet={cnt} -> {txt}")
            cv2.rectangle(vis, (x, y), (x + CELL, y + CELL), (0, 255, 0), 1)
            cv2.putText(vis, f"{pick[0][:16]} {sim:.2f} x{cnt}", (x, y + CELL - 3),
                        cv2.FONT_HERSHEY_SIMPLEX, 0.33, (0, 255, 255), 1)
    if debug:
        cv2.imwrite(str(APP_DIR / "debug_stash.png"), vis)
    return out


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
    def __init__(self, prices, out_q, debug=False, bank=None):
        super().__init__(daemon=True)
        self.prices, self.q, self.debug = prices, out_q, debug
        self.bank = bank or IconBank()
        self.paused = False
        self.tooltip, self.listing = [], []
        self.t_tooltip = self.t_listing = 0

    def push(self):
        self.q.put(self.tooltip + self.listing)

    def hide_badges(self):
        """Stitky se pri snimani skryji, aby neprekryvaly text pod sebou (a OCR necetlo vlastni stitky)."""
        if self.tooltip or self.listing:
            self.q.put([])
            time.sleep(0.2)

    def grab(self, sct, box):
        from PIL import Image
        shot = sct.grab(box)
        return Image.frombytes("RGB", shot.size, shot.rgb)

    def do_tooltip(self, sct, mon):
        self.hide_badges()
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
        self.hide_badges()
        img = self.grab(sct, mon)
        t0 = time.time()
        res = scan_stash(img, mon["left"], mon["top"], self.prices, self.bank, self.debug)   # rychle, bez OCR
        if res:                                      # stash / inventar: policka + ikony z poe.ninja
            self.listing = res
            print(f"[stash] {len(res)} cen za {time.time() - t0:.1f} s")
        else:                                        # okno se seznamem (Angie "I have"): OCR nazvu
            badges, _ = scan_list(img, mon["left"], mon["top"], self.prices, self.debug)
            if badges:
                self.listing = badges
                print(f"[seznam] {len(badges)} cen za {time.time() - t0:.1f} s")
            else:
                x, y = cursor()
                msg = "Nic nenalezeno"
                if res is None:
                    msg += " (ikony se jeste pripravuji)" if self.bank.busy else " (ikony nejsou stazene)"
                self.listing = [(x + 20, y + 20, msg)]
        self.t_listing = time.time()
        self.push()

    def start_bank(self):
        """Stazeni ikon z poe.ninja + priprava rozpoznavani, na pozadi (jednou, dalsi starty jen nacitaji)."""
        if self.prices.images and not self.bank.busy:
            threading.Thread(target=self.bank.sync, args=(dict(self.prices.images),), daemon=True).start()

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
                self.q.put("QUIT")                              # slusne zavrit okno overlaye
                threading.Timer(1.5, lambda: __import__("os")._exit(0)).start()   # pojistka
                return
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
                    self.start_bank()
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
        if badges == "QUIT":
            root.destroy()
            return
        if badges is not None:
            cv.delete("all")
            for b in badges:
                x, y, text = b[:3]
                if not text:
                    continue
                size = 9 if len(b) > 3 else 12
                right = len(b) > 4 and b[4] == "r"          # x = pravy okraj stitku
                t = cv.create_text(x - 6 if right else x + 6, y + 3, text=text, anchor="ne" if right else "nw",
                                   fill="#ffd54a", font=("Segoe UI", size, "bold"))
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
    bank = IconBank()
    bank.sync(prices.images)
    print("--- jako stash:", scan_stash(img, 0, 0, prices, bank, True))
    print("--- jako tooltip:", scan_tooltip(img, 0, 0, prices, True))
    badges, _ = scan_list(img, 0, 0, prices, True)
    print("--- jako seznam:", badges)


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
    scanner = Scanner(prices, out_q, debug)
    scanner.start_bank()           # ikony z predchoziho behu nacist hned, nemusi se cekat na ceny
    scanner.start()
    print(f"Bezi. Tooltip: {HOTKEY_TOOLTIP}, seznam: {HOTKEY_LIST}, pauza: {HOTKEY_PAUSE}, konec: {HOTKEY_QUIT}. "
          "Hru nech v rezimu Windowed Fullscreen.")
    run_overlay(out_q)
    import os
    os._exit(0)          # jistota: zadne vlakno ani podproces nesmi zustat bezet


if __name__ == "__main__":
    main()
