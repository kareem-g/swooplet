"""What the next training round adds to the commands (see NEXT_ROUND.md). Builds on lfm_data.py, tool_data.py and omni_data.py; the prompt and the answers stay the same.

  long tasks       "open Mail, then click New Message, type hello and press send": answer = the first step, then "next " + the rest in the person's own words.
                   Typing and keys follow at once, everything else waits for the new screen (the same rule as two_steps in omni_data.py).
  other languages  lang_data.py, Chinese first. The words are never put into English, also not after "next".
  drags            more ways to say it, on lists and on pictures
  Windows          lists with Windows programs and Windows keys
  hard to find     several things with the same name, told apart by order, place or what is beside them; and very small things

Phrasings in *_TEST and under "test" in lang_data.py are never used for training.
  python next_data.py POOLS.json            shows examples
  python next_data.py POOLS.json --tests OUT.json     writes the tests for swooplet_test.py (pools.json comes from voice_make.py)"""
import random, re
from lfm_data import list_task, type_command, key_command, scroll_command, speak, payload, clean_name, WORDS, CLICK, TEST_CLICK, OPEN_APP, OPEN_APP_TEST, TEST_TYPE, TEST_PRESS
from tool_data import panel, SLIDERS, say_num
from omni_data import bare, lower1, write_command, right, OPENING
from lang_data import LANGS

ROW = re.compile(r"^(\d{3}) (menu item|search field|password field|\S+) (.+)$")
def rows_in(text): return [m.groups() for l in text.split("\n") if (m := ROW.match(l))]           # unlike rows_of: "search field Name" has a role of two words
def as_text(rows): return "\n".join(f"{i:03d} {k} {n}" for i, (k, n) in enumerate(rows, 1))
def a_screen(rng, pool): return list_task(rng, pool, commands=0)[0]
def said_name(kind, n): return n.split(" > ")[-1].strip(".") if kind == "menu" else n
def single(rows):
    """Things whose name is on the list only once"""
    low = [said_name(k, n).lower() for _, k, n in rows]; return [(i, k, said_name(k, n)) for i, k, n in rows if low.count(said_name(k, n).lower()) == 1]

# ---------- long tasks ----------
JOIN = [" and then ", " then ", ", then ", ", ", " and ", ", after that ", ", next ", ". Then ", " and after that "]
JOIN_TEST = [" and once that is done ", ", when it is ready ", " and finally "]
def follows(lines): return lines.split("\n")[0].split()[0] in ("type", "key")
def answer_of(steps, joins):
    """steps: [(words, lines)], joins: what is said between them. The first step and what can follow at once, then the rest in the person's words."""
    i = 1
    while i < len(steps) and follows(steps[i][1]): i += 1
    rest = "".join((joins[j - 1] if j > i else "") + steps[j][0] for j in range(i, len(steps)))
    return "\n".join([s[1] for s in steps[:i]] + (["next " + rest] if rest else [])), i
def sentence(steps, joins): return "".join((joins[j - 1] if j else "") + s[0] for j, s in enumerate(steps))
def step(rng, rows, test=False, names=(), clicks=0.72):
    """One step in English whose thing is on this list: (words, lines)"""
    r = rng.random(); things = single(rows)
    if r < clicks and things:
        i, k, n = rng.choice(things); t = rng.choice((OPEN_APP_TEST if test else OPEN_APP) if k == "app" else TEST_CLICK if test else CLICK); q = bare(t.format(n=n if rng.random() < 0.6 else n.lower()))
        return lower1(q if test or OPENING.match(q) else "click " + n), f"click {i}"
    if r < clicks + 0.7 * (1 - clicks):
        q, a = (lambda p: (rng.choice(TEST_TYPE[:4] if test else ["type {p}", "type {p}", "write {p}", "enter {p}", "type in {p}"]).format(p=p), f"type {p}"))(" ".join(rng.sample(WORDS, rng.randint(1, 4))) if test or rng.random() < 0.7 else payload(rng, names))
        if re.search(r"\b(and|then|next|after)\b|, |\n", a): return step(rng, rows, test, names, clicks)          # then nobody could tell where the text ends
        return bare(q), a
    q, a = scroll_command(rng) if rng.random() < 0.4 else key_command(rng, TEST_PRESS if test else None); q = lower1(bare(q)); return (q, a) if q else step(rng, rows, test, names, clicks)
def chain_turns(rng, text, other, k=6, names=()):
    """k long commands whose first step is on this list. other: rows of another screen of the same program, for the later steps."""
    rows = rows_in(text); out = []
    for _ in range(k):
        n = rng.choices([2, 3, 4, 5, 6, 7, 8], [2, 5, 5, 4, 3, 2, 1])[0]; steps = [step(rng, rows, names=names, clicks=0.85)] + [step(rng, other, names=names) for _ in range(n - 1)]; joins = [rng.choice(JOIN) for _ in steps]
        if rng.random() < 0.08: q, a = write_command(rng); steps.append((lower1(bare(q)), a))              # "... and write an email to my boss"
        out.append((speak(sentence(steps, joins), rng, keep_case=True), answer_of(steps, joins)[0]))
    return out
def chain_task(rng, pool, names=(), k=6): return (t := a_screen(rng, pool)), chain_turns(rng, t, rows_in(a_screen(rng, pool)), k, names)
def whole_chain(rng, pool, n, make=step, join=JOIN_TEST, dress=lambda s: s):
    """A whole task for the test: {"said", "steps": [(list, right answer)]}, a new screen for every answer"""
    steps, screens = [], []
    while len(steps) < n:
        t = dress(a_screen(rng, pool)); s = make(rng, rows_in(t), True)
        if not steps and not s[1].startswith("click"): continue
        steps.append(s); screens.append(t)
    joins = [rng.choice(join) for _ in steps]; said = sentence(steps, joins); out = []; at = 0
    while at < n: a, used = answer_of(steps[at:], joins[at:]); out.append((screens[at], a)); at += used
    return {"said": said, "steps": out}
def run_chain(ask, chain):
    """Does the whole task the way the app does: the words after "next" are the next command. ask(list, words) -> answer. (steps done right, steps)"""
    said = chain["said"]
    for k, (text, want) in enumerate(chain["steps"]):
        got = ask(text, said).strip()
        if not right(got, want): return k, len(chain["steps"]), (said, want, got)
        said = got.split("\n")[-1].removeprefix("next ")
    return len(chain["steps"]), len(chain["steps"]), None

# ---------- drags ----------
DRAG = ["drag {a} to {b}", "drag the {a} onto the {b}", "drag {a} into {b}", "move {a} into {b}", "drop {a} on {b}", "drag and drop {a} onto {b}", "move {a} over to {b}", "put {a} into {b}", "grab {a} and drop it on {b}", "slide {a} over to {b}", "drag {a} on top of {b}", "move the {a} to the {b}", "hold {a} and drag it to {b}", "drag {a} from here to {b}"]
DRAG_TEST = ["pull {a} across to {b}", "take {a} and drop it in {b}", "carry {a} over and let go on {b}"]
def drag_turn(rng, rows, test=False):
    (i, _, a), (j, _, b) = rng.sample([t for t in single(rows) if t[1] not in ("menu",)], 2); q = rng.choice(DRAG_TEST if test else DRAG).format(a=a, b=b); return q if test else speak(q, rng, keep_case=True), f"drag {i} {j}"
MARK = ['select the text "{n}" by dragging', "drag over {n} to select it", "drag across the words {n}", "highlight the text {n} with the mouse"]                    # on a picture: from the left end to the right end

# ---------- Windows ----------
WIN_APPS = """File Explorer|Microsoft Edge|Google Chrome|Firefox|Settings|Control Panel|Task Manager|Notepad|Paint|Calculator|Snipping Tool|Photos|Microsoft Store|Command Prompt|PowerShell|Windows Terminal|Outlook|Microsoft Word|Microsoft Excel|Microsoft PowerPoint|OneNote|Microsoft Teams|OneDrive|Clock|Calendar|Mail|Sticky Notes|Xbox|Media Player|Device Manager|Disk Cleanup|WordPad|Visual Studio Code|Visual Studio|Notepad++|7-Zip File Manager|Paint 3D|Phone Link|Maps|Camera|Spotify|Discord|Slack|Zoom|Steam|VLC media player|Adobe Acrobat|Adobe Photoshop|WhatsApp|Telegram|Obsidian|GIMP|LibreOffice Calc|LibreOffice Writer|PuTTY|WinRAR|FileZilla""".split("|")
WIN_BAR = [("button", "Start"), ("button", "Task View"), ("button", "Show hidden icons"), ("button", "Notification Center"), ("search field", "Type here to search"), ("button", "Widgets"), ("button", "Volume mixer")]
WIN_KEYS = {"key desktop": ["show the desktop", "hide everything and show the desktop", "go to the desktop"], "key win+e": ["press windows e", "windows key plus E"], "key win+i": ["press windows i", "win plus I"], "key alt+tab": ["alt tab", "press alt tab", "flip between the windows with alt tab"], "key alt+f4": ["alt F4", "press alt and F4"], "key win+shift+s": ["windows shift s", "press windows shift S"], "key win+v": ["windows V", "press windows key and V"], "key ctrl+shift+escape": ["control shift escape", "press control shift escape"],
    "key win+tab": ["windows tab", "press windows key and tab"], "key win+r": ["windows R", "press windows key and R"], "window left": ["snap this window to the left", "snap left"], "window right": ["snap this window to the right", "snap right"], "window full": ["maximize this", "make the window full size"], "window minimize": ["minimize this window", "send this window to the taskbar"]}
WIN_TEST = [("I want to look at the desktop", "key desktop"), ("do the windows key and E", "key win+e"), ("do an alt F4", "key alt+f4"), ("glue this window to the left half", "window left"), ("use windows key with V", "key win+v"), ("tuck this window away in the taskbar", "window minimize")]
def windows_screen(rng, text):
    """The same list as it looks on Windows: its own programs, the taskbar, no Mac menus"""
    rows = [(k, n) for _, k, n in rows_in(text) if k not in ("app", "menu")]; have = {n.lower() for _, n in rows}; bar = [b for b in rng.sample(WIN_BAR, rng.randint(1, 5)) if b[1].lower() not in have]; have |= {n.lower() for _, n in bar}
    return as_text(rows + bar + [("app", a) for a in rng.sample(WIN_APPS, rng.randint(4, 26)) if a.lower() not in have])
def windows_task(rng, pool, names=(), k=9):
    text = windows_screen(rng, a_screen(rng, pool)); rows = rows_in(text); out = []; apps = {n.lower() for _, kind, n in rows if kind == "app"}
    for _ in range(k):
        r = rng.random()
        if r < 0.25: a = rng.choice(sorted(WIN_KEYS)); out.append((speak(rng.choice(WIN_KEYS[a]), rng), a))
        elif r < 0.33 and (gone := [a for a in WIN_APPS if a.lower() not in apps and not any(a.lower() in n.lower() or n.lower() in a.lower() for _, _, n in rows)]): out.append((speak(rng.choice(OPEN_APP[:8]).format(n=rng.choice(gone)), rng), "look"))
        elif r < 0.42: out.append(drag_turn(rng, rows))
        elif r < 0.6: out += chain_turns(rng, text, rows, 1, names)
        else: q, a = step(rng, rows, names=names, clicks=0.95); out.append((speak(q, rng, keep_case=a.startswith("type")), a))
    return text, out

# ---------- other languages ----------
def lang_speak(rng, L, s, end=True):
    if rng.random() < 0.18: s = rng.choice(L["polite"]) + s
    if end and rng.random() < 0.4: s = re.sub(r"[.。]$", "", s) + rng.choice(L["end"])
    return s[0].upper() + s[1:] if rng.random() < 0.4 else s
def lang_screen(rng, text, L):
    """(list, {number: how this person calls it}): some things get names the language has its own word for, shown in English or in that language"""
    own = rng.random() < 0.5; rows = [(k, n) for _, k, n in rows_in(text)]; have = {n.lower() for _, n in rows}; new = []; taken = set()
    def add(words, kinds, n):
        for e in rng.sample(sorted(words), min(n, len(words))):
            w = words[e]
            if e.lower() in have or w in taken: continue
            taken.add(w); have.add(e.lower()); new.append((rng.choice(kinds), w if own else e, w))
    add(L["names"], ["button", "button", "link", "tab", "menu item", "icon"], rng.randint(4, 14)); add(L["apps"], ["app"], rng.randint(2, 6))
    els, apps = [(k, n, n) for k, n in rows if k != "app"], [(k, n, n) for k, n in rows if k == "app"]; els += [e for e in new if e[0] != "app"]; rng.shuffle(els); apps += [e for e in new if e[0] == "app"]; rng.shuffle(apps)
    els = els[:60]; full = els + apps; return as_text([(k, n) for k, n, _ in full]), {f"{i:03d}": w for i, (_, n, w) in enumerate(full, 1) if w != n or w in taken}
def lang_step(rng, rows, L, own, test=False, clicks=0.8, kind=None):
    """One step in this language: (words, lines). own: {number: the word of this language}"""
    T = {**L, **L["test"], "fixed": L["test"]["fixed"]} if test else L; r = rng.random(); things = single(rows); mine = [t for t in things if t[0] in own]; sure = {x for v in L["fixed"].values() for x in v}
    if kind in ("click", "open", "show") or kind is None and r < clicks:
        want_app = kind == "open" or kind is None and rng.random() < 0.35; box = [t for t in (mine if mine and rng.random() < 0.65 else things) if kind == "show" or (t[1] == "app") == want_app] or [t for t in things if kind == "show" or (t[1] == "app") == want_app] or things
        i, k, n = rng.choice(box); n = own.get(i, n); q = rng.choice(T["show"] if kind == "show" else T["open"] if k == "app" else T["click"]).format(n=n)
        if q in sure: q = L["click"][0].format(n=n)                                                                          # a bare name that also means a key, such as "save"
        return q, f"{'show' if kind == 'show' else 'click'} {i}"
    if kind == "type" or kind is None and r < clicks + 0.6 * (1 - clicks): p = rng.choice(L["p"]) if rng.random() < 0.8 else " ".join(rng.sample(WORDS, 2)); return rng.choice(T["type"]).format(p=p), f"type {p}"
    a = rng.choice(sorted(k for k in T["fixed"] if kind == "fixed" or k.startswith(("key", "scroll")))); return rng.choice(T["fixed"][a]), a
def lang_turn(rng, text, own, L, kind, test=False):
    T = {**L, **L["test"]} if test else L; rows = rows_in(text); say = (lambda s, end=True: s) if test else (lambda s, end=True: lang_speak(rng, L, s, end)); call = lambda t: own.get(t[0], t[2])
    if kind in ("click", "open", "show", "fixed"): q, a = lang_step(rng, rows, L, own, test, kind=kind); return say(q), a
    if kind == "type":
        q, a = lang_step(rng, rows, L, own, test, kind="type"); e = not test and rng.random() < 0.25; return say(q + (rng.choice(L["enter"]) if e else ""), False), a + ("\nkey enter" if e else "")
    if kind in ("double", "right"): t = rng.choice([t for t in single(rows) if t[1] != "app"] or single(rows)); return say(rng.choice(L[kind]).format(n=call(t))), f"{kind} {t[0]}"
    if kind == "look":
        shown = {n.lower() for _, _, n in rows} | set(own.values()); gone = [w for e, w in L["names"].items() if e.lower() not in shown and w not in shown and not any(w in s or s in w for s in shown)]
        return (say(rng.choice([t for t in T["click"] if t != "{n}"]).format(n=rng.choice(gone))), "look") if gone else None
    if kind == "drag": a, b = rng.sample([t for t in single(rows) if t[1] != "menu"], 2); return say(rng.choice(T["drag"]).format(a=call(a), b=call(b))), f"drag {a[0]} {b[0]}"
    if kind == "write": y = rng.choice(L["y"]); return say(rng.choice(T["write"]).format(w=rng.choice(L["w"]), y=y, t=rng.choice(L["t"]))), "write"
    if kind == "long":
        n = 3 if test else rng.choices([2, 3, 4, 5, 6], [3, 4, 3, 2, 1])[0]; steps = [lang_step(rng, rows, L, own, test, clicks=1.0)] + [lang_step(rng, rows, L, own, test, clicks=0.65) for _ in range(n - 1)]; joins = [rng.choice(T["join"]) for _ in steps]
        return say(sentence(steps, joins), False), answer_of(steps, joins)[0]
    raise ValueError(kind)
def with_panel(rng, text, own, L):
    """Sliders and checkboxes at the end of the list: (list, words, [(number, kind, word)])"""
    words = L.get("knobs", {}); rows = rows_in(text); have = {n.lower() for _, _, n in rows}; new = [(k, n, v) for k, n, v in panel(rng) if k in ("slider", "checkbox") and n.lower() not in have and words.get(n) not in own.values()]; at = len(rows)
    return as_text([(k, n) for _, k, n in rows] + [(k, f"{n} {v}") for k, n, v in new]), [(f"{at + i:03d}", k, words.get(n, n)) for i, (k, n, _) in enumerate(new, 1)]
def set_turn(rng, knobs, L, test=False):
    i, k, n = rng.choice(knobs); T = L["test"] if test else L
    if k == "checkbox" and not test: on = rng.random() < 0.5; return lang_speak(rng, L, rng.choice(L["on" if on else "off"]).format(n=n)), f"set {i} {'on' if on else 'off'}"
    sliders = [x for x in knobs if x[1] == "slider"]
    if not sliders: return None
    i, _, n = rng.choice(sliders); v = rng.randint(0, 20) * 5; q = rng.choice(T["set"]).format(n=n, v=v); return q if test else lang_speak(rng, L, q), f"set {i} {v}"
KINDS = {"click": 26, "open": 15, "double": 2, "right": 2, "show": 6, "look": 9, "fixed": 14, "type": 9, "write": 4, "drag": 5, "long": 15}
def lang_task(rng, pool, code=None, k=9):
    code = code or rng.choices(list(LANGS), [L["share"] for L in LANGS.values()])[0]; L = LANGS[code]; text, own = lang_screen(rng, a_screen(rng, pool), L); knobs = []; out = []
    if rng.random() < 0.3: text, knobs = with_panel(rng, text, own, L)
    if knobs: own = {**own, **{i: n for i, _, n in knobs}}
    for kind in rng.choices(list(KINDS), list(KINDS.values()), k=k):
        if knobs and rng.random() < 0.35: t = set_turn(rng, knobs, L)
        else: t = lang_turn(rng, without(text, knobs), own, L, kind)
        if t: out.append(t)
    return text, out
def without(text, knobs): gone = {k[0] for k in knobs}; return "\n".join(l for l in text.split("\n") if l[:3] not in gone)

# ---------- hard to find on a picture ----------
ORDER = ["first", "second", "third", "fourth", "fifth"]
NTH, NTH_TEST = ["click the {o} {n} from the {s}", "the {o} {n} from the {s}", "press the {o} {n} button from the {s}", "click the {n} that is {o} from the {s}", "select {n}, the {o} one from the {s}"], ["counting from the {s}, hit {n} number {k}", "I mean the {o} of the {n} ones, going from the {s}"]
BESIDE, BESIDE_TEST = ["click the {n} next to {m}", "click {n} beside {m}", "press the {n} button in the row of {m}", "the {n} next to {m}", "click the {n} that belongs to {m}", "click {n} for {m}"], ["there is a {n} on the same line as {m}, click that", "for {m}, use its {n}"]
WHERE, WHERE_TEST = ["click the {n} at the {p}", "click the {n} in the {p}", "the {n} at the {p}", "press {n} on the {p} side"], ["not the other one, the {n} towards the {p}"]
def middle(b): return (b[0] + b[2]) / 2, (b[1] + b[3]) / 2
def hard_clicks(rows, size, rng, test=False):
    """rows: named elements of one screenshot, [{"text", "bbox"}] -> [(words, box, why)] for things that have a name another one also has"""
    w, h = size; named, seen = {}, set()
    for r in rows:
        n = clean_name(r.get("text")); b = tuple(r["bbox"])
        if n and (n.lower(), b) not in seen: seen.add((n.lower(), b)); named.setdefault(n.lower(), []).append((n, b))
    alone = [v[0] for v in named.values() if len(v) == 1]; out = []; T = (NTH_TEST, BESIDE_TEST, WHERE_TEST) if test else (NTH, BESIDE, WHERE)
    for v in named.values():
        if not 2 <= len(v) <= 5: continue
        n = v[0][0]; c = [middle(b) for _, b in v]; xs, ys = [x for x, _ in c], [y for _, y in c]; tall = max(b[3] - b[1] for _, b in v); wide = max(b[2] - b[0] for _, b in v)
        gap = lambda z: min(q - p for p, q in zip(sorted(z), sorted(z)[1:]))
        for axis, other, side, room in ((ys, xs, ("top", "bottom"), tall), (xs, ys, ("left", "right"), wide)):                       # in one column, or in one line
            if max(other) - min(other) > (wide if axis is ys else tall) or gap(axis) < room: continue
            order = sorted(range(len(v)), key=lambda i: axis[i]); i = rng.randrange(len(v)); back = rng.random() < 0.3; k = len(v) - 1 - i if back else i
            out.append((rng.choice(T[0]).format(o=ORDER[k], k=k + 1, n=n, s=side[back]), v[order[i]][1], "order"))
        for m, b in rng.sample(alone, len(alone)):                                                                                    # beside something that is there only once
            x, y = middle(b); line = [i for i in range(len(v)) if abs(c[i][1] - y) < 0.4 * max(tall, b[3] - b[1])]
            if len(line) != 1 or abs(c[line[0]][0] - x) > 0.35 * w or m.lower() == n.lower(): continue
            if any(abs(q[1] - y) < 1.2 * max(tall, b[3] - b[1]) for i, q in enumerate(c) if i != line[0]): continue
            out.append((rng.choice(T[1]).format(n=n, m=m), v[line[0]][1], "beside")); break
        if len(v) == 2:
            dx, dy = abs(xs[0] - xs[1]) / w, abs(ys[0] - ys[1]) / h
            if max(dx, dy) > 0.45 and min(dx, dy) < 0.25: i = rng.randrange(2); z = xs if dx > dy else ys; p = ("left", "right") if dx > dy else ("top", "bottom"); out.append((rng.choice(T[2]).format(n=n, p=p[z[i] > z[1 - i]]), v[i][1], "place"))
    return out
def small(b, size): return (b[2] - b[0]) * (b[3] - b[1]) < 0.0004 * size[0] * size[1]             # about 27 x 27 points on a 1920 x 1080 screen

DIGITS = ["111101101101111", "010110010010111", "111001111100111", "111001111001111", "101101111001001", "111100111001111", "111100111101111", "111001010010010", "111101111101111", "111101111001111"]
def with_grid(img):
    """The lines and numbers that the app draws on every picture it sends (app/brain/src/grid.rs), so the model can be trained and tested on what it really gets"""
    import numpy as np; from PIL import Image
    a = np.asarray(img.convert("RGB")).copy(); h, w = a.shape[:2]
    if w < 40 or h < 40: return img
    def blend(where, colour, k): a[where] = np.floor(a[where].astype(np.float32) * (1 - k) + np.array(colour, np.float32) * k + 0.5).clip(0, 255).astype(np.uint8)
    def label(x, y, text, colour):
        tw, th = len(text) * 8 + 2, 12; x, y = min(x, max(0, w - tw)), min(y, max(0, h - th)); blend(np.s_[y:y + th, x:x + tw], (8, 10, 16), 0.78)
        for n, d in enumerate(text):
            for k, bit in enumerate(DIGITS[int(d)]):
                if bit == "1": u, v = x + 2 + (n * 4 + k % 3) * 2, y + 2 + k // 3 * 2; a[v:v + 2, u:u + 2] = colour
    for n in range(1, 10): x = min(n * w // 10, w - 1); blend(np.s_[:, x:x + 2], (80, 170, 255), 0.62); label(min(x + 2, max(0, w - 26)), 2 + n % 3 * 15, str(n * 100), (170, 220, 255))
    for n in range(1, 10): y = min(n * h // 10, h - 1); blend(np.s_[y:y + 2, :], (255, 80, 80), 0.62); label(2, min(y + 2, max(0, h - 12)), str(n * 100), (255, 190, 190))
    return Image.fromarray(a)

# ---------- the tests of the new kinds ----------
def next_tests(pools, seed=79):
    """(kind, list, command, answer), like omni_tests, always the same ones"""
    rng = random.Random(seed); keys = sorted(pools); out = []; a = lambda: a_screen(rng, pools[rng.choice(keys)])
    for _ in range(20): t = windows_screen(rng, a()); i, k, n = rng.choice([x for x in single(rows_in(t)) if x[1] == "app"]); out.append(("Windows: open", t, rng.choice(OPEN_APP_TEST).format(n=n), f"click {i}"))
    for q, w in WIN_TEST * 2: out.append(("Windows: keys", windows_screen(rng, a()), q, w))
    for _ in range(25): t = a(); out.append(("drag on a list", t, *drag_turn(rng, rows_in(t), True)))
    for code, L in LANGS.items():
        many = 3 if code == "zh" else 1
        for kind, n in (("click", 7), ("open", 5), ("show", 3), ("type", 3), ("fixed", 5), ("look", 3), ("drag", 2), ("write", 1), ("long", 3)):
            for _ in range(n * many):
                t, own = lang_screen(rng, a(), L); q = lang_turn(rng, t, own, L, kind, True)
                if q: out.append((f"{code}: {kind}" if code == "zh" else code, t, *q))
        for _ in range(2 * many):
            t, own = lang_screen(rng, a(), L); t, knobs = with_panel(rng, t, own, L)
            if knobs and (q := set_turn(rng, knobs, L, True)): out.append((f"{code}: set" if code == "zh" else code, t, *q))
    return out
def chain_tests(pools, seed=80, each=10):
    """Whole tasks of 3, 5 and 8 steps in English, 4 steps in Chinese: [(kind, chain)]"""
    rng = random.Random(seed); keys = sorted(pools); out = [(f"{n} steps", whole_chain(rng, pools[rng.choice(keys)], n)) for n in (3, 5, 8) for _ in range(each)]; L = LANGS["zh"]
    for _ in range(each):
        store = {}
        def dress(t): t, own = lang_screen(rng, t, L); store[t] = own; return t
        def make(rng, rows, test): return lang_step(rng, rows, L, store[as_text([(k, n) for _, k, n in rows])], test)
        out.append(("4 steps in Chinese", whole_chain(rng, pools[rng.choice(keys)], 4, make, L["test"]["join"], dress)))
    return out
def test_words(pools): return {t[2].strip().lower() for t in next_tests(pools)} | {c["said"].strip().lower() for _, c in chain_tests(pools)}

if __name__ == "__main__":
    import sys, json, collections
    pools = {k: v for k, v in json.load(open(sys.argv[1])).items() if len(v) >= 10}; rng = random.Random(3); pick = lambda: pools[rng.choice(sorted(pools))]
    if "--tests" in sys.argv:
        T, C = next_tests(pools), chain_tests(pools); json.dump({"tests": [[*t, None, None] for t in T], "chains": C}, open(sys.argv[sys.argv.index("--tests") + 1], "w"), ensure_ascii=False)
        print(len(T), "tests", dict(collections.Counter(t[0] for t in T)), "|", len(C), "whole tasks"); sys.exit()
    def show(name, text, turns): r = {i: n for i, _, n in rows_in(text)}; print("\n" + name); [print(f"  {q!r}\n      -> {a!r}  {r.get(a.split(chr(10))[0][-3:], '')}") for q, a in turns]
    show("LONG", *chain_task(rng, pick())); show("WINDOWS", *windows_task(rng, pick())); [show(c, *lang_task(rng, pick(), c, 12 if c == "zh" else 6)) for c in LANGS]
