"""Real long tasks, drags and Windows screens from AgentNet (xlangai, MIT licence) for the next round. Runs on a free Kaggle CPU session, like agentnet_prep.py.
People did these tasks step by step. Here the steps that follow each other become one long command, so the model learns to do the first one and pass the rest on:
  "click the Insert button, then type hello and press enter, then drag the picture to the corner"  ->  click 412 087 / type hello / key enter / next drag the picture to the corner
Output: steps.jsonl (one picture per line, with what is done now and what comes after) and pics_*.bin (the JPEGs back to back).
  python agentnet_steps.py OUT_FOLDER            settings from the environment: MAX_PICS (60000, about 10 GB), WINDOWS (0.6 of the pictures)"""
import ast, collections, hashlib, json, os, random, re, sys, time
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path
from agentnet_prep import OUT, TMP, ROOT, CUT, curl, describe, directory, fetch_pictures
MAX_PICS, WINDOWS = int(os.environ.get("MAX_PICS", 60000)), float(os.environ.get("WINDOWS", 0.6))
DRAG = re.compile(r"^(?:click and |left[- ]?click and |press and hold and )?drag\b(?: and drop\b)?\s*", re.I)
NAMES = {"return": "enter", "esc": "escape", "command": "cmd", "control": "ctrl", "windows": "win", "winleft": "win", "pgdn": "pagedown", "pgup": "pageup", "del": "delete", "ctrlleft": "ctrl", "shiftleft": "shift", "altleft": "alt", " ": "space", "arrowdown": "down", "arrowup": "up", "arrowleft": "left", "arrowright": "right"}
KEYS = {"enter", "escape", "tab", "space", "backspace", "delete", "up", "down", "left", "right", "pageup", "pagedown", "home", "end", *(f"f{i}" for i in range(1, 13))}; MODS = {"cmd", "ctrl", "alt", "option", "shift", "win"}

def calls(code):
    """[(name, values, named values)] of a step's code; None if it is anything but plain calls"""
    try: body = ast.parse((code or "").strip()).body
    except (SyntaxError, ValueError): return None
    out = []
    for e in body:
        if not (isinstance(e, ast.Expr) and isinstance(e.value, ast.Call) and isinstance(e.value.func, ast.Attribute)): return None
        try: out.append((e.value.func.attr, [ast.literal_eval(a) for a in e.value.args], {k.arg: ast.literal_eval(k.value) for k in e.value.keywords}))
        except ValueError: return None
    return out
def spot(a, k):
    x, y = k.get("x", a[0] if a else None), k.get("y", a[1] if len(a) > 1 else None)
    return (float(x), float(y)) if all(isinstance(v, (int, float)) and 0.002 < v < 0.998 for v in (x, y)) else None
def key_name(k): k = str(k).lower(); k = NAMES.get(k, k); return k if k in KEYS | MODS or len(k) == 1 and k.isalnum() else None
def drag_words(action):
    """'Drag the "Report" file to the "Archive" folder to sort it.' -> 'drag the "Report" file to the "Archive" folder'"""
    s = re.sub(r"\s+", " ", action or "").strip()
    if not s.isascii() or not (m := DRAG.match(s)): return None
    s = re.split(r"(?<=[\w\")])\. (?=[A-Z])", s[m.end():], maxsplit=1)[0]; held = []; s = re.sub(r'"[^"]*"', lambda m: held.append(m[0]) or f"\x00{len(held) - 1}\x00", s); s = CUT.sub("", s).strip(" .,;:"); s = re.sub("\x00(\\d+)\x00", lambda m: held[int(m[1])], s)
    return "drag " + s if 6 <= len(s) <= 200 and re.search(r"\b(to|into|onto|over|on|left|right|up|down|across|from|toward|towards|until)\b", s) else None
def read_step(v):
    """One recorded step -> (words, [["click", x, y] or ["drag", x, y, x2, y2] or ["type", text] or ["key", name] or ["scroll", way, n]]), "skip" for waiting, or None if it can not be used"""
    c = calls(v.get("code"))
    if not c or not v.get("last_step_correct") or v.get("last_step_redundant"): return None
    names = [n for n, _, _ in c]; n, a, k = c[0]
    if names == ["wait"] or names == ["sleep"]: return "skip"
    if names == ["moveTo", "dragTo"]:
        p, q, w = spot(*c[0][1:]), spot(*c[1][1:]), drag_words(v.get("action")); return (w, [["drag", *p, *q]]) if p and q and w and abs(p[0] - q[0]) + abs(p[1] - q[1]) > 0.01 else None
    if len(c) > 1: return None
    if n in ("click", "doubleClick", "rightClick") and k.get("button", "left") == "left" and k.get("clicks", 1) == 1:
        p, d = spot(a, k), describe(v.get("action")); verb, said = {"click": ("click", "click "), "doubleClick": ("double", "double click "), "rightClick": ("right", "right click ")}[n]
        return (said + d[0], [[verb, *p]]) if p and d else None
    if n in ("write", "typewrite"):
        t = str(k.get("message", a[0] if a else "")); enter = t.endswith("\n"); t = t.strip()
        if not 1 <= len(t) <= 80 or "\n" in t or "\t" in t or re.search(r"\b(and|then|next|after)\b|, ", t): return None                  # the end of the text must be clear in a sentence
        return f"type {t}" + (" and press enter" if enter else ""), [["type", t]] + ([["key", "enter"]] if enter else [])
    if n == "press":
        ks = k.get("keys", a[0] if a else None); ks = [ks] if isinstance(ks, str) else ks; names = {key_name(x) for x in ks or [None]}; times = len(ks or []) * int(k.get("presses", 1))
        if len(names) != 1 or None in names or times > 20: return None
        w = names.pop(); return f"press {w}" + (f" {times} times" if times > 1 else ""), [["key", w + (f" {times}" if times > 1 else "")]]
    if n == "hotkey":
        ks = k.get("keys", a[0] if a and isinstance(a[0], (list, tuple)) else a); ks = [key_name(x) for x in ks or [None]]
        return ("press " + " ".join(ks), [["key", "+".join(ks)]]) if None not in ks and 2 <= len(ks) <= 4 and all(x in MODS for x in ks[:-1]) and ks[-1] not in MODS else None
    if n == "scroll":
        d = k.get("clicks", a[0] if a else 0)
        return (f"scroll {'up' if d > 0 else 'down'}", [["scroll", "up" if d > 0 else "down", 5]]) if isinstance(d, (int, float)) and d else None
    return None
def runs(steps):
    """Steps that follow each other without a gap -> [(picture, what is done now, the words of now and of everything after)]"""
    out, run = [], []
    def close():
        i = 0
        while i < len(run):
            j = i + 1
            while j < len(run) and all(a[0] in ("type", "key") for a in run[j][2]): j += 1          # typing and keys need no new look
            out.append((run[i][0], [a for r in run[i:j] for a in r[2]], [r[1] for r in run[i:j]], [r[1] for r in run[j:j + 7]])); i = j
        run.clear()
    for s in steps:
        r = read_step(s["value"])
        if r == "skip": continue
        if r is None: close(); continue
        run.append((s["image"], *r))
    close(); return out

def choose():
    system, why, tasks = {}, collections.Counter(), []
    import subprocess
    for l in curl(ROOT + "meta_data_merged.jsonl").splitlines(): d = json.loads(l); system[d["task_id"]] = {"Darwin": "mac", "Windows": "windows"}.get(d.get("system"))
    p = subprocess.Popen(["curl", "-sL", "--retry", "5", ROOT + "agentnet_win_mac_18k.jsonl"], stdout=subprocess.PIPE, bufsize=1 << 22)
    for l in p.stdout:
        d = json.loads(l); o = system.get(d["task_id"])
        if not o: continue
        for s in d.get("traj") or []: why[("used " if (r := read_step(s["value"])) else "not used ") + ("+".join(n for n, _, _ in calls(s["value"].get("code")) or []) or "code that can not be read")[:40]] += 1
        for pic, now, said, later in runs(d.get("traj") or []): tasks.append({"image": pic, "os": o, "task": d["task_id"], "now": now, "said": said, "later": later})
    print("steps:", json.dumps(dict(why.most_common(40)), indent=1), flush=True); return pick(tasks)
def pick(tasks, most=None):
    """Drags first, then the pictures with the most to do after them; never two rows for one picture."""
    most = most or MAX_PICS; seen, out, n = set(), [], collections.Counter(); worth = lambda t: (any(a[0] == "drag" for a in t["now"]), min(4, len(t["later"])) + len(t["now"]) * 0.5, hashlib.md5((t["task"] + t["image"]).encode()).hexdigest()); room = {"windows": most * WINDOWS, "mac": most * (1 - WINDOWS)}
    for t in sorted(tasks, key=worth, reverse=True):
        if t["image"] in seen or n[t["os"]] >= room[t["os"]] or not t["later"] and len(t["now"]) == 1 and t["now"][0][0] != "drag": continue             # one single click is already in agentnet.jsonl
        seen.add(t["image"]); n[t["os"]] += 1; out.append(t)
    return out

if __name__ == "__main__":
    t0 = time.time(); clock = lambda: f"[{(time.time() - t0) / 60:.1f} min]"; OUT.mkdir(parents=True, exist_ok=True); TMP.mkdir(parents=True, exist_ok=True); tasks = choose(); idx = directory(); tasks = [t for t in tasks if t["image"] in idx]
    print(clock(), len(tasks), "pictures", dict(collections.Counter(t["os"] for t in tasks)), "drags:", sum(t["now"][0][0] == "drag" for t in tasks), flush=True); assert len(tasks) > 5000 and sum(t["now"][0][0] == "drag" for t in tasks) > 300, "far fewer steps than expected: look at the list of steps above, the code format may be different"
    with ProcessPoolExecutor(os.cpu_count() or 4) as pool: where = fetch_pictures(sorted({t["image"] for t in tasks}, key=lambda k: idx[k][:2]), idx, pool, clock)
    with open(OUT / "steps.jsonl", "w") as f:
        for t in tasks:
            if t["image"] in where: f.write(json.dumps({"pic": where[t["image"]], **{k: t[k] for k in ("os", "task", "now", "said", "later")}}) + "\n")
    import shutil; shutil.rmtree(TMP, ignore_errors=True); print(clock(), "| GB", round(sum(f.stat().st_size for f in OUT.iterdir()) / 1e9, 2), "\nSTEPS DONE", flush=True)
