"""Tests "look, zoom in, look again" on full-size screens. First the whole screen, then a close-up around the first answer.
Usage: python lfm_zoom_test.py MODEL.gguf MMPROJ.gguf FOLDER   (FOLDER has list.json: [[file, command, [x1, y1, x2, y2]], ...])"""
import base64, io, json, math, re, statistics as st, subprocess, sys, threading, time, urllib.request
from pathlib import Path
from PIL import Image
model, mmproj, folder = sys.argv[1], sys.argv[2], Path(sys.argv[3]); PORT = 8091
free = lambda: int(re.search(r"percentage: (\d+)%", subprocess.run(["memory_pressure"], capture_output=True, text=True).stdout)[1])
if free() < 35: raise SystemExit("Not enough free memory, not starting.")
srv = subprocess.Popen(["llama-server", "-m", model, "--mmproj", mmproj, "-c", "2048", "-np", "1", "-ngl", "99", "-b", "1024", "-ub", "1024", "-cms", "0", "--image-max-tokens", "600", "--cache-ram", "0", "--host", "127.0.0.1", "--port", str(PORT)], stdout=open("/tmp/lfm_mac.log", "w"), stderr=subprocess.STDOUT)
def guard():
    while srv.poll() is None:
        if free() < 20: srv.kill(); print("guard stopped the model"); return
        time.sleep(0.5)
threading.Thread(target=guard, daemon=True).start()
def fit(w, h, M):
    s = min(1.0, math.sqrt(M * 1024 / (w * h))); W, H = max(2, round(w * s / 32)), max(2, round(h * s / 32))
    while W * H > M: W, H = (W - 1, H) if W / H > w / h else (W, H - 1)
    return W * 32, H * 32
def png(im, M):
    b = io.BytesIO(); im.resize(fit(*im.size, M), Image.LANCZOS).save(b, "PNG", compress_level=1); return base64.b64encode(b.getvalue()).decode()
def ask(p, text):
    b = json.dumps({"prompt": {"prompt_string": "<|im_start|>user\n" + MARK + text + "<|im_end|>\n<|im_start|>assistant\n", "multimodal_data": [p]}, "temperature": 0, "n_predict": 12, "cache_prompt": True}).encode()
    t = time.perf_counter(); r = json.load(urllib.request.urlopen(urllib.request.Request(f"http://127.0.0.1:{PORT}/completion", b, {"Content-Type": "application/json"}), timeout=60))
    m = re.match(r"\s*(?:click|double|right) (\d{3}) (\d{3})", r["content"]); return time.perf_counter() - t, ((int(m[1]) + .5) / 1000, (int(m[2]) + .5) / 1000) if m else None
try:
    for _ in range(120):
        try: urllib.request.urlopen(f"http://127.0.0.1:{PORT}/health", timeout=1); break
        except Exception: time.sleep(0.5)
    MARK = json.load(urllib.request.urlopen(f"http://127.0.0.1:{PORT}/props")).get("media_marker") or "<__media__>"
    L = json.loads((folder / "list.json").read_text()); ways = [(0.5, 300), (0.35, 300), (0.35, 200), (0.25, 200)]; one, inside, two, t2 = [], {w: 0 for w in ways}, {w: 0 for w in ways}, {w: [] for w in ways}
    for f, q, b in L:
        im = Image.open(folder / f).convert("RGB"); W, H = im.size; ok = lambda p: bool(p and b[0] <= p[0] * W <= b[2] and b[1] <= p[1] * H <= b[3])
        _, p = ask(png(im, 600), q); one.append(ok(p))
        if not p: continue
        for w in ways:
            cw, ch = int(W * w[0]), int(H * w[0]); x, y = min(max(0, int(p[0] * W - cw / 2)), W - cw), min(max(0, int(p[1] * H - ch / 2)), H - ch)
            inside[w] += x <= b[0] and y <= b[1] and x + cw >= b[2] and y + ch >= b[3]; s, r = ask(png(im.crop((x, y, x + cw, y + ch)), w[1]), q); t2[w].append(s)
            two[w] += ok(((x + r[0] * cw) / W, (y + r[1] * ch) / H) if r else p)
    print(f"{len(L)} clicks | one look: {sum(one)}")
    for w in ways: print(f"  close-up of {w[0]:.0%} of the screen, {w[1]} blocks: {two[w]} right | target was in the close-up {inside[w]} times | extra time {st.median(t2[w]):.2f}s")
finally:
    srv.terminate(); srv.wait(10); print("model closed, memory free", free(), "%")
