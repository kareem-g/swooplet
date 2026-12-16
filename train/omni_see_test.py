"""How well does the all-in-one model find things on a screenshot before training? python omni_see_test.py MODEL.gguf MMPROJ.gguf FOLDER   (FOLDER/list.json: [[file, command, [x1, y1, x2, y2]], ...])"""
import base64, io, json, math, os, re, statistics as st, subprocess, sys, threading, time, urllib.request
from PIL import Image
model, mm, folder = sys.argv[1:4]; MOST = int(sys.argv[4]) if len(sys.argv) > 4 else 600; P = 8091
def free(): return int(re.search(r"percentage: (\d+)%", subprocess.run(["memory_pressure"], capture_output=True, text=True).stdout)[1])
if free() < 40: sys.exit("not enough free memory")
low = [100]; use = {"mem": [], "gpu": [], "cpu": []}; srv = subprocess.Popen(["llama-server", "-m", model, "--mmproj", mm, "-c", "2048", "-np", "1", "-ngl", "99", "-b", "1024", "-ub", "1024", "--cache-ram", "0", "--image-max-tokens", str(MOST), "--host", "127.0.0.1", "--port", str(P)], stdout=open("/tmp/omni_see.log", "w"), stderr=subprocess.STDOUT)
def watch():
    while srv.poll() is None:
        f = free(); low[0] = min(low[0], f); p = subprocess.run(["ps", "-o", "rss=,%cpu=", "-p", str(srv.pid)], capture_output=True, text=True).stdout.split(); g = re.search(r'"Device Utilization %"=(\d+)', subprocess.run(["ioreg", "-r", "-d", "1", "-c", "IOAccelerator"], capture_output=True, text=True).stdout)
        if len(p) == 2: use["mem"].append(int(p[0]) / 1024); use["cpu"].append(float(p[1]))
        if g: use["gpu"].append(int(g[1]))
        if f < 15: srv.kill(); print(f"STOPPED: only {f}% memory free", flush=True)
        time.sleep(1)
def fit(w, h):
    s = min(1.0, math.sqrt(MOST * 1024 / (w * h))); W, H = max(2, round(w * s / 32)), max(2, round(h * s / 32))
    while W * H > MOST: W, H = (W - 1, H) if W / H > w / h else (W, H - 1)
    return W * 32, H * 32
def ask(im, q):
    b = io.BytesIO(); im.resize(fit(*im.size), Image.LANCZOS).save(b, "PNG", compress_level=1)
    p = f"<|im_start|>user\n{mark}Find this on the screen: {q}\nAnswer only with a JSON array: [{{\"label\": ..., \"bbox\": [x1, y1, x2, y2]}}]. Coordinates are normalized to [0, 1].<|im_end|>\n<|im_start|>assistant\n<think></think>[{{\"label\": \"it\", \"bbox\": ["
    t = time.perf_counter(); r = json.load(urllib.request.urlopen(urllib.request.Request(f"http://127.0.0.1:{P}/completion", json.dumps({"prompt": {"prompt_string": p, "multimodal_data": [base64.b64encode(b.getvalue()).decode()]}, "temperature": 0, "n_predict": 24, "stop": ["]"], "cache_prompt": False}).encode(), {"Content-Type": "application/json"}), timeout=90)); return "[" + r["content"], time.perf_counter() - t, r["timings"]
try:
    threading.Thread(target=watch, daemon=True).start()
    for _ in range(200):
        try: urllib.request.urlopen(f"http://127.0.0.1:{P}/health", timeout=1); break
        except Exception: time.sleep(0.3)
    mark = json.load(urllib.request.urlopen(f"http://127.0.0.1:{P}/props")).get("media_marker") or "<__media__>"; L = json.load(open(os.path.join(folder, "list.json"))); ok = near = 0; T, rd, none = [], [], 0
    for k, (f, q, b) in enumerate(L):
        im = Image.open(os.path.join(folder, f)).convert("RGB"); W, H = im.size; a, s, t = ask(im, q); T.append(s); rd.append(t["prompt_ms"] / 1000); m = re.search(r"\[\s*([\d.]+)\s*,\s*([\d.]+)\s*,\s*([\d.]+)\s*,\s*([\d.]+)", a)
        if not m: none += 1
        else:
            v = [float(x) for x in m.groups()]; z = 1 if max(v) <= 1.5 else 1000; x, y = (v[0] + v[2]) / 2 / z * W, (v[1] + v[3]) / 2 / z * H; ok += b[0] <= x <= b[2] and b[1] <= y <= b[3]; near += abs(x - (b[0] + b[2]) / 2) < W * .05 and abs(y - (b[1] + b[3]) / 2) < H * .05
        if k < 3: print(repr(a[:150]), "| right:", [round(b[0] / W, 3), round(b[1] / H, 3), round(b[2] / W, 3), round(b[3] / H, 3)], flush=True)
        if k % 20 == 19: print(f"{k + 1}: {ok} right, {near} close, {none} without a place", flush=True)
    print(f"RESULT {ok}/{len(L)} right, {near} close | looking {st.median(rd):.2f} s, all {st.median(T):.2f} s | memory up to {max(use['mem']):.0f} MB, processor {st.mean(use['cpu']):.0f}% of one core, graphics chip {st.mean(use['gpu'] or [0]):.0f}%, lowest free memory {low[0]}%")
finally:
    srv.terminate()
    try: srv.wait(10)
    except subprocess.TimeoutExpired: srv.kill()
