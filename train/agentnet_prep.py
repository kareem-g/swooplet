"""Prepares real Mac and Windows clicks from AgentNet (xlangai, MIT licence) for lfm_train.py. Runs on a free Kaggle CPU session.
The pictures sit in a 124 GB split zip: each part is downloaded, the wanted pictures are taken out as JPEG, the part is deleted.
Output: agentnet.jsonl (one picture per line with its clicks) and pics_*.bin (the JPEGs back to back).
Local check: python agentnet_prep.py OUT_FOLDER LIMIT_TASKS"""
import collections, hashlib, io, json, os, random, re, struct, subprocess, sys, time, zlib
from concurrent.futures import ProcessPoolExecutor, ThreadPoolExecutor
from pathlib import Path
import numpy as np
from PIL import Image
OUT = Path(sys.argv[1] if len(sys.argv) > 1 else "/kaggle/working/agentnet"); LIMIT = int(sys.argv[2]) if sys.argv[2:] and sys.argv[2].isdigit() else 0
TMP = Path("/tmp/agentnet") if not LIMIT else OUT / "tmp"; MAX_WINDOWS = int(os.environ.get("MAX_WINDOWS", 45000))
ROOT = "https://huggingface.co/datasets/xlangai/AgentNet/resolve/main/"; ZIP = ROOT + "win_mac_images/"; LAST = 23
part_name = lambda k: f"images.z{k + 1:02d}" if k < LAST else "images.zip"
def curl(url, a=None, b=None, dest=None):
    for i in range(6):
        p = subprocess.run(["curl", "-sfL", "--retry", "4", "--connect-timeout", "30", *(["-r", f"{a}-{b}"] if a is not None else []), *(["-o", str(dest)] if dest else []), url], capture_output=True)
        if p.returncode == 0: return p.stdout
        time.sleep(5 * 2 ** i)
    raise RuntimeError(f"download failed: {url} {p.stderr[-200:]}")

# ---------- which clicks ----------
KIND = {"click": "click", "doubleClick": "double", "rightClick": "right"}
START = re.compile(r"^(?:left[- ]?click|double[- ]?click|right[- ]?click|click|select|open|press|tap|choose)(?: on| onto| inside| in| at| into)?\s+", re.I)
NOT_BEFORE_TO = r"(?<!next)(?<!adjacent)(?<!close)(?<!corresponding)(?<!related)(?<!according)(?<!relative)(?<!belonging)(?<!similar)(?<!closest)(?<!nearest)(?<!due)(?<!back)(?<!set)(?<!addressed)"
CUT = re.compile(NOT_BEFORE_TO + r",? (?:in order )?to (?!the\b|a\b|an\b|\"|\d)[a-z]+\b.*$|,? (?:and (?:then )?|then )(?:type|press|enter|drag|select|paste|choose|open|begin|start|hold|confirm|save)\b.*$|,? (?:so that|which will|that will|that appears|which appears|which currently|allowing|enabling|as the next|for (?:creating|opening|editing|adding|further))\b.*$", re.I)
PART = "button|link|tab|option|icon|menu|menu item|field|checkbox|box|file|folder|app|application|item|section|category|dropdown|search bar|search box|text box|toggle|radio button|column|row|image|thumbnail|video|cell|heading|page|bookmark|extension"
SHORT = re.compile(rf'^(?:the |an? )?"([^"]{{2,36}})"(?: ({PART})\b|$| in\b| on\b| at\b| from\b| under\b)', re.I); PLAIN = re.compile(rf"^(?:the )?((?:[A-Z][\w.+&-]*)(?: [A-Z][\w.+&-]*){{0,3}}) ({PART})\b")
def describe(action):
    """'Click on the "Insert" button in the top toolbar to open the menu.' -> ('the "Insert" button in the top toolbar', 'Insert', 'button')"""
    s = re.sub(r"\s+", " ", action or "").strip()
    if not s.isascii() or not START.match(s): return None
    s = re.split(r"(?<=[\w\")])\. (?=[A-Z])", START.sub("", s, count=1))[0]
    held = []; s = re.sub(r'"[^"]*"', lambda m: held.append(m[0]) or f"\x00{len(held) - 1}\x00", s)      # never cut inside a name
    s = CUT.sub("", s).strip(" .,;:"); s = re.sub("\x00(\\d+)\x00", lambda m: held[int(m[1])], s)
    if not 4 <= len(s) <= 220: return None
    m = SHORT.match(s) or PLAIN.match(s); return s, (m[1].strip() if m else None), ((m[2] or "").lower() or None if m else None)

def choose():
    system = {}
    for l in curl(ROOT + "meta_data_merged.jsonl").splitlines():
        d = json.loads(l); system[d["task_id"]] = {"Darwin": "mac", "Windows": "windows"}.get(d.get("system"))
    p = subprocess.Popen(["curl", "-sL", "--retry", "5", ROOT + "agentnet_win_mac_18k.jsonl"], stdout=subprocess.PIPE, bufsize=1 << 22); tasks = {}; why = collections.Counter()
    for l in p.stdout:
        d = json.loads(l); osname = system.get(d["task_id"]); found = {}
        if not osname or (LIMIT and osname != "mac"): continue
        for s in d.get("traj") or []:
            v = s["value"]; m = re.fullmatch(r"pyautogui\.(click|doubleClick|rightClick)\(x=([\d.]+), y=([\d.]+)(?:, .*)?\)", (v.get("code") or "").strip())
            if not m: continue
            if not v.get("last_step_correct"): why["marked wrong"] += 1; continue
            x, y, t = float(m[2]), float(m[3]), describe(v.get("action"))
            if not t or not (0.002 < x < 0.998 and 0.002 < y < 0.998): why["no clear English description"] += 1; continue
            why["kept " + osname] += 1; found.setdefault(s["image"], []).append([KIND[m[1]], x, y, *t])
        if found: tasks[d["task_id"]] = (osname, found)
        if LIMIT and len(tasks) >= LIMIT: p.kill(); break
    print(dict(why), flush=True); win = sorted((k for k, v in tasks.items() if v[0] == "windows"), key=lambda k: hashlib.md5(k.encode()).hexdigest()); n = 0
    for k in win:
        if n >= MAX_WINDOWS: tasks.pop(k)
        else: n += len(tasks[k][1])
    return tasks

# ---------- pictures ----------
def directory():
    h = subprocess.run(["curl", "-sIL", ZIP + "images.zip"], capture_output=True, text=True, errors="replace").stdout
    size = max(int(l.split(":")[1]) for l in h.splitlines() if l.lower().startswith(("content-length", "x-linked-size")))
    tail = curl(ZIP + "images.zip", size - 4096, size - 1); j = tail.rfind(b"PK\x06\x06"); count, cs, co = struct.unpack("<QQQ", tail[j + 32:j + 56]); cd = curl(ZIP + "images.zip", co, co + cs - 1)
    idx, p = {}, 0
    while cd[p:p + 4] == b"PK\x01\x02":
        f = struct.unpack("<4s6H3L5H2L", cd[p:p + 46]); method, csize, usize, nl, xl, cl, dk, off = f[4], f[8], f[9], f[10], f[11], f[12], f[13], f[16]
        name = cd[p + 46:p + 46 + nl].decode("utf8", "replace"); x = cd[p + 46 + nl:p + 46 + nl + xl]; q = 0
        while q + 4 <= len(x):
            t, n = struct.unpack("<HH", x[q:q + 4]); b = x[q + 4:q + 4 + n]; r = 0
            if t == 1:
                if usize == 0xffffffff: usize = struct.unpack("<Q", b[r:r + 8])[0]; r += 8
                if csize == 0xffffffff: csize = struct.unpack("<Q", b[r:r + 8])[0]; r += 8
                if off == 0xffffffff: off = struct.unpack("<Q", b[r:r + 8])[0]; r += 8
                if dk == 0xffff: dk = struct.unpack("<L", b[r:r + 4])[0]
            q += 4 + n
        idx[name.split("/")[-1]] = (dk, off, csize, method, nl); p += 46 + nl + xl + cl
    assert len(idx) == count, (len(idx), count); return idx
def raw(dk, off, n):                               # bytes of the zip; a picture may run on into the next part
    f = TMP / part_name(dk)
    if not LIMIT:
        with open(f, "rb") as h: h.seek(off); d = h.read(n)
    else: d = curl(ZIP + part_name(dk), off, off + n - 1)
    return d + raw(dk + 1, 0, n - len(d)) if len(d) < n and dk < LAST else d
def take(job):                                     # one worker: unpack some pictures into its own .bin file
    name, items = job; done = []
    with open(OUT / name, "wb") as out:
        for k, (dk, off, cs, method, nl) in items:
            try:
                d = raw(dk, off, 30 + nl + 64 + cs); assert d[:4] == b"PK\x03\x04"; a, b = struct.unpack("<HH", d[26:30]); d = d[30 + a + b:30 + a + b + cs]
                im = Image.open(io.BytesIO(zlib.decompress(d, -15) if method == 8 else d)).convert("RGB")
                if im.width * im.height > 1.7e6: s = (1.7e6 / (im.width * im.height)) ** .5; im = im.resize((round(im.width * s), round(im.height * s)), Image.LANCZOS)
                o = io.BytesIO(); im.save(o, "JPEG", quality=90, subsampling=0); done.append((k, [name, out.tell(), o.tell(), im.width, im.height])); out.write(o.getvalue())
            except Exception as e: done.append((k, repr(e)[:150]))
    return done

def fetch_pictures(need, idx, pool, clock):            # {name: where it is now}; downloads the zip part by part
    parts, where, bad, cpu = collections.defaultdict(list), {}, [], os.cpu_count() or 4
    for k in need: parts[idx[k][0]].append((k, idx[k]))
    with ThreadPoolExecutor(2) as net:
        get = lambda k: curl(ZIP + part_name(k), dest=TMP / part_name(k)); coming = {k: net.submit(get, k) for k in (0, 1)} if not LIMIT else {}
        for k in range(LAST + 1):
            if not LIMIT:
                coming[k].result()
                if k < LAST: coming[k + 1].result()                        # a picture may end in the next part
                if k + 2 <= LAST: coming[k + 2] = net.submit(get, k + 2)
            it = parts[k]; jobs = [(f"pics_{k:02d}_{w}.bin", it[w::cpu]) for w in range(cpu) if it[w::cpu]]
            for res in pool.map(take, jobs):
                for key, v in res: (bad.append((key, v)) if isinstance(v, str) else where.__setitem__(key, v))
            (TMP / part_name(k)).unlink(missing_ok=True)
            if not LIMIT: print(clock(), f"part {k + 1}/24", len(where), "pictures", len(bad), "failed", bad[-1:], flush=True)
    assert len(bad) < 0.02 * len(need) + 2, bad[:5]; return where

# ---------- the same button in other pictures of the task ----------
def open_pic(p):
    with open(OUT / p[0], "rb") as f: f.seek(p[1]); return Image.open(io.BytesIO(f.read(p[2])))
def spread(job):
    task, osname, found, where = job; rows = []; used = collections.Counter(); pics = {k: np.asarray(open_pic(where[k]).convert("L"), dtype=np.int16) for k in found if k in where}; names = list(pics)
    for k in names:
        a = pics[k]; H, W = a.shape; clicks = [[*c, 1] for c in found[k]]
        for j in names:
            b = pics[j]
            if j == k or b.shape != a.shape: continue
            for c in found[j]:
                if not c[4] or used[j, c[3]] >= 3 or re.search(r"\b(current|new|first|last|next|selected|active|open)\b", c[3], re.I): continue   # only items with a clear name of their own
                x, y = int(c[1] * W), int(c[2] * H); s = np.s_[max(0, y - 22):y + 22, max(0, x - 60):x + 60]; p, q = a[s], b[s]; diff = np.abs(p - q)
                if q[12:-12, 35:-35].std() < 14 or diff.mean() > 2.5 or (diff > 40).mean() > 0.004: continue               # empty area, or it looks different here
                if any(abs(x - o[1] * W) < 14 and abs(y - o[2] * H) < 12 for o in clicks): continue
                clicks.append([*c, 0]); used[j, c[3]] += 1
        rows.append({"pic": where[k], "os": osname, "task": task, "clicks": clicks})
    return rows

if __name__ == "__main__":
    t0 = time.time(); clock = lambda: f"[{(time.time() - t0) / 60:.1f} min]"; OUT.mkdir(parents=True, exist_ok=True); TMP.mkdir(parents=True, exist_ok=True); cpu = os.cpu_count() or 4
    tasks = choose(); idx = directory(); need = sorted({k for _, f in tasks.values() for k in f if k in idx}, key=lambda k: idx[k][:2])
    print(clock(), len(tasks), "tasks,", len(need), "pictures", flush=True)
    with ProcessPoolExecutor(cpu) as pool:
        where = fetch_pictures(need, idx, pool, clock)
        stat = collections.Counter()
        with open(OUT / "agentnet.jsonl", "w") as f:
            for rows in pool.map(spread, [(t, o, found, {k: where[k] for k in found if k in where}) for t, (o, found) in tasks.items()], chunksize=1 if LIMIT else 16):
                for r in rows: f.write(json.dumps(r) + "\n"); stat[r["os"] + " pictures"] += 1; stat[r["os"] + " clicks"] += len(r["clicks"]); stat[r["os"] + " own clicks"] += sum(c[-1] for c in r["clicks"])
    import shutil; shutil.rmtree(TMP, ignore_errors=True)
    print(clock(), dict(stat), "| GB", round(sum(f.stat().st_size for f in OUT.iterdir()) / 1e9, 2), "\nPREP DONE", flush=True)
