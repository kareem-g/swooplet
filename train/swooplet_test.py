"""Tests the trained all-in-one Swooplet on a computer: typed and spoken commands, clicks on screenshots, speed, memory, processor and graphics chip.
python swooplet_test.py MODEL.gguf MMPROJ.gguf [--tests tests.json --voice FOLDER] [--screens FOLDER] [--next next_tests.json] [--looks 600:0.3:200,300:0.35:200:grid] [--every 1] [--server llama-server] [--out result.json]
--next: long tasks, other languages, drags and Windows (omni_train.py writes that file). --looks: other ways to look, blocks of the first look : part of the screen in the close-up : blocks of the close-up, and "grid" for the lines the app draws.
The prompts are exactly the ones the model was trained with (omni_train.py); llama-server adds the marks around a picture or sound by itself. It closes the model when memory runs low."""
import argparse, base64, collections, io, json, math, os, re, statistics as st, subprocess, sys, threading, time, urllib.request
from PIL import Image
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__))); from omni_data import right, WRITER; from next_data import run_chain, with_grid
A = argparse.ArgumentParser(); A.add_argument("model"); A.add_argument("mmproj"); A.add_argument("--tests"); A.add_argument("--voice"); A.add_argument("--screens"); A.add_argument("--next"); A.add_argument("--looks", default="600:0.3:200"); A.add_argument("--every", type=int, default=1); A.add_argument("--server", default="llama-server"); A.add_argument("--out"); A.add_argument("--most", type=int, default=600); A = A.parse_args(); P = 8091
HEAD = "<|im_start|>system\nYou control the computer. Answer only with actions.<|im_end|>\n<|im_start|>user\n"; SAID = "The person said:"; ANSWER = "<|im_end|>\n<|im_start|>assistant\n<think></think>"
def free(): return int(re.search(r"percentage: (\d+)%", subprocess.run(["memory_pressure"], capture_output=True, text=True).stdout)[1])
def fit(w, h, most, grow=1.0):                     # the same as in omni_train.py
    s = min(grow, math.sqrt(most * 1024 / (w * h))); W, H = max(2, round(w * s / 32)), max(2, round(h * s / 32))
    while W * H > most: W, H = (W - 1, H) if W / H > w / h else (W, H - 1)
    while W * H < 64: W, H = W + 1, H + 1
    return W * 32, H * 32
def post(path, d): return json.load(urllib.request.urlopen(urllib.request.Request(f"http://127.0.0.1:{P}{path}", json.dumps(d).encode(), {"Content-Type": "application/json"}), timeout=90))
def ask(prompt, media=(), n=60):
    t = time.perf_counter(); r = post("/completion", {"prompt": {"prompt_string": prompt, "multimodal_data": [base64.b64encode(m).decode() for m in media]} if media else prompt, "temperature": 0, "n_predict": n, "cache_prompt": True}); return r["content"].strip(), time.perf_counter() - t, r["timings"]
def png(im, most, grow=1.0, grid=False): b = io.BytesIO(); im = im.resize(fit(*im.size, most, grow), Image.LANCZOS); im = with_grid(im) if grid else im; im.save(b, "PNG", compress_level=1); return b.getvalue(), im.width * im.height // 1024
safe = lambda s: s.replace("<", "(").replace("|", "/"); listed = lambda l: HEAD + "On screen:\n" + l.replace("<", "(") + "\n\n" + SAID
def point(a): m = re.match(r"(?:click|double|right|show) (\d{3}) (\d{3})", a); return ((int(m[1]) + .5) / 1000, (int(m[2]) + .5) / 1000) if m else None
if free() < 35: sys.exit("not enough free memory, nothing started")
srv = subprocess.Popen([A.server, "-m", A.model, "--mmproj", A.mmproj, "-c", "4096", "-np", "1", "-ngl", "99", "-b", "1024", "-ub", "1024", "--cache-ram", "0", "--image-max-tokens", str(A.most), "--host", "127.0.0.1", "--port", str(P)], stdout=open("/tmp/swooplet_test.log", "w"), stderr=subprocess.STDOUT); low = [100]; use = collections.defaultdict(list); R = {}
def watch():
    while srv.poll() is None:
        f = free(); low[0] = min(low[0], f); p = subprocess.run(["ps", "-o", "rss=,%cpu=", "-p", str(srv.pid)], capture_output=True, text=True).stdout.split(); g = re.search(r'"Device Utilization %"=(\d+)', subprocess.run(["ioreg", "-r", "-d", "1", "-c", "IOAccelerator"], capture_output=True, text=True).stdout)
        if len(p) == 2: use["mem"].append(int(p[0]) / 1024); use["cpu"].append(float(p[1]))
        if g: use["gpu"].append(int(g[1]))
        if f < 15: srv.kill(); print(f"STOPPED: only {f}% memory free", flush=True)
        time.sleep(1)
def usage(): r = f"memory up to {max(use['mem'] or [0]):.0f} MB, processor {st.mean(use['cpu'] or [0]):.0f}% of one core, graphics chip {st.mean(use['gpu'] or [0]):.0f}%, lowest free memory {low[0]}%"; use.clear(); low[0] = 100; return r
def wrong_count(text, extra, t):                   # the server must see exactly as many tokens as in training
    n = len(post("/tokenize", {"content": text, "add_special": True, "parse_special": True})["tokens"]) + extra; got = t["prompt_n"] + (t.get("cache_n") or 0); return None if n == got else f"tokens: expected {n}, the server saw {got}"
try:
    threading.Thread(target=watch, daemon=True).start()
    for _ in range(300):
        try: urllib.request.urlopen(f"http://127.0.0.1:{P}/health", timeout=1); break
        except Exception:
            if srv.poll() is not None: sys.exit("the model did not start, see /tmp/swooplet_test.log")
            time.sleep(0.3)
    mark = json.load(urllib.request.urlopen(f"http://127.0.0.1:{P}/props")).get("media_marker") or "<__media__>"; usage()
    if A.tests:
        T = json.load(open(A.tests))[::A.every]
        for way in ("typed", "spoken"):
            by, secs, wrong, kept = collections.defaultdict(list), [], [], []
            if way == "spoken" and not A.voice: continue
            for kind, l, q, want, where, heard in sorted(T, key=lambda t: t[1]):
                if way == "spoken" and not where: continue
                base = listed(l); ask(base, n=0)       # the list is read as soon as the screen changes, before the person speaks
                if way == "typed": a, s, t = ask(base + " " + safe(q) + ANSWER)
                else:
                    with open(os.path.join(A.voice, f"voice_{where[0]}.bin"), "rb") as f: f.seek(where[1]); a, s, t = ask(base + mark + ANSWER, [f.read(where[2])])
                ok = bool(right(a, want)); by[kind].append(ok); secs.append(s); kept.append(t.get("cache_n") or 0)
                if not ok: wrong.append([kind, q, want, a])
            n = sum(map(len, by.values())); R[way] = {"right": sum(map(sum, by.values())), "of": n, "by kind": {k: f"{sum(v)}/{len(v)}" for k, v in by.items()}, "seconds (middle)": round(st.median(secs), 2), "seconds (slowest 10%)": round(sorted(secs)[int(n * .9)], 2), "kept from the list": st.median(kept), "use": usage(), "wrong": wrong}
            print(way, json.dumps({k: v for k, v in R[way].items() if k != "wrong"}, indent=1)); [print("  wrong:", w) for w in wrong[:12]]; sys.stdout.flush()
    if A.next:
        D = json.load(open(A.next)); by, secs, wrong, whole = collections.defaultdict(list), [], [], collections.defaultdict(list)
        def answer(l, q): base = listed(l); ask(base, n=0); a, sec, _ = ask(base + " " + safe(q) + ANSWER, n=220); secs.append(sec); return a
        for kind, l, q, want, *_ in D["tests"][::A.every]:
            a = answer(l, q); by[kind].append(bool(right(a, want)))
            if not by[kind][-1]: wrong.append([kind, q, want, a])
        for kind, c in D["chains"][::A.every]:
            done, n, miss = run_chain(answer, c); whole[kind].append((done, n))
            if miss: wrong.append([kind, *miss])
        R["next"] = {"by kind": {k: f"{sum(v)}/{len(v)}" for k, v in by.items()}, "whole tasks": {k: f"{sum(a == b for a, b in v)}/{len(v)}" for k, v in whole.items()}, "seconds (middle)": round(st.median(secs), 2), "use": usage(), "wrong": wrong}
        print("next", json.dumps({k: v for k, v in R["next"].items() if k != "wrong"}, indent=1, ensure_ascii=False)); [print("  wrong:", w) for w in wrong[:20]]; sys.stdout.flush()
    for look in A.looks.split(",") if A.screens else []:
        most, part, close, *grid = look.split(":"); most, part, close, grid = min(int(most), A.most), float(part), int(close), bool(grid)
        one = two = 0; L = json.load(open(os.path.join(A.screens, "list.json")))[::A.every]; s1, s2 = [], []; note = None
        for k, (f, q, b) in enumerate(L):
            im = Image.open(os.path.join(A.screens, f)).convert("RGB"); w, h = im.size; inside = lambda p: int(bool(p and b[0] <= p[0] * w <= b[2] and b[1] <= p[1] * h <= b[3])); d, n = png(im, most, 1.0, grid); text = " " + safe(q) + ANSWER
            a, s, t = ask(HEAD + mark + "\n" + SAID + text, [d]); s1.append(s); p = point(a)
            if k == 0: note = wrong_count(HEAD + "<|vision_start|><|vision_end|>\n" + SAID + text, n, t)
            if not p: s2.append(0); continue
            one += inside(p); cw, ch = int(part * w), int(part * h); x, y = int(min(max(0, p[0] * w - cw / 2), w - cw)), int(min(max(0, p[1] * h - ch / 2), h - ch)); d, _ = png(im.crop((x, y, x + cw, y + ch)), close, 1.6, grid)
            a, s, t = ask(HEAD + mark + "\n" + SAID + text, [d]); s2.append(s); z = point(a); two += inside(((x + z[0] * cw) / w, (y + z[1] * ch) / h) if z else p)
        R["screenshots " + look] = {"first look": one, "with close-up": two, "of": len(L), "seconds first look": round(st.median(s1), 2), "seconds close-up": round(st.median(s2), 2), "use": usage(), "note": note}; print("screenshots", look, json.dumps(R["screenshots " + look], indent=1), flush=True)
    R["writing"] = {}
    for q in ("make me a grocery list of milk, eggs, bread and two kilos of chicken", "write an email to my boss saying I'm sick today and can't come in"): a, s, t = ask(f"<|im_start|>system\n{WRITER}<|im_end|>\n<|im_start|>user\n{q}{ANSWER}", n=220); R["writing"][q] = a; print(f"{q} ({s:.1f} s, {t['predicted_per_second']:.0f} tokens a second):\n{a}\n", flush=True)
    R["writing use"] = usage(); print(R["writing use"])
    if A.out: json.dump(R, open(A.out, "w"), indent=1)
finally:
    srv.terminate()
    try: srv.wait(10)
    except subprocess.TimeoutExpired: srv.kill()
    print("closed, free memory", free(), "%")
