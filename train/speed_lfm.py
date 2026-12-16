"""How fast can a model read a screen and answer on this Mac? Uses the LFM2 prompt format. Ignores whether the answer is right.
Usage: python speed_any.py MODEL.gguf MMPROJ.gguf IMAGES_DIR [sizes in MP, e.g. 1.0,0.6,0.35] [extra llama-server flags...]"""
import base64, io, json, math, re, statistics as st, subprocess, sys, threading, time, urllib.request
from pathlib import Path
from PIL import Image
model, mmproj, data = sys.argv[1:4]; sizes = [float(x) for x in (sys.argv[4] if len(sys.argv) > 4 else "1.0,0.6,0.35").split(",")]
PORT, MIN_FREE = 8091, 20
def free(): return int(re.search(r"percentage: (\d+)%", subprocess.run(["memory_pressure"], capture_output=True, text=True).stdout)[1])
start = low = free()
if start < 45: raise SystemExit(f"Only {start}% memory free; not starting.")
srv = subprocess.Popen(["llama-server", "-m", model, "--mmproj", mmproj, "-c", "4096", "-np", "1", "-ngl", "99", "-b", "512", "-ub", "512", "--cache-ram", "0",
    "--host", "127.0.0.1", "--port", str(PORT), *sys.argv[5:]], stdout=open("/tmp/speed_any.log", "w"), stderr=subprocess.STDOUT)
def guard():
    global low
    while srv.poll() is None:
        low = min(low, free())
        if low < MIN_FREE: srv.kill(); print("guard stopped the model"); return
        time.sleep(0.5)
threading.Thread(target=guard, daemon=True).start()
MARK = None
def ask(url, text, n):
    """Raw prompt, so the first call can stop exactly at the end of the picture. text=None means: only read the screen."""
    global MARK
    if MARK is None: MARK = json.load(urllib.request.urlopen(f"http://127.0.0.1:{PORT}/props")).get("media_marker") or "<__media__>"
    p = "<|im_start|>user\n" + MARK + ("" if text is None else text + "<|im_end|>\n<|im_start|>assistant\n")
    b = json.dumps({"prompt": {"prompt_string": p, "multimodal_data": [url.split(",")[1]]}, "temperature": 0, "n_predict": n, "cache_prompt": True}).encode()
    t = time.perf_counter(); r = json.load(urllib.request.urlopen(urllib.request.Request(f"http://127.0.0.1:{PORT}/completion", b, {"Content-Type": "application/json"}), timeout=120))
    return time.perf_counter() - t, r["content"], r.get("timings", {})
try:
    for _ in range(120):
        try: urllib.request.urlopen(f"http://127.0.0.1:{PORT}/health", timeout=1); break
        except Exception:
            if srv.poll() is not None: raise SystemExit("server stopped, see /tmp/speed_any.log")
            time.sleep(0.5)
    rows = [(r, p) for r in json.loads((Path(data) / "rows.json").read_text()) if (p := Path(data) / "images" / r["platform"] / f"{r['id']}.png").exists()]
    print(f"{Path(model).name} loaded | free {start}% -> {free()}%", flush=True)
    for mp in sizes:
        read, act, toks, reuse, last = [], [], [], [], ""
        for i, (r, p) in enumerate(rows[:8]):
            im = Image.open(p).convert("RGB"); s = min(1, math.sqrt(mp * 1e6 / (im.width * im.height))); b = io.BytesIO()
            im.resize((int(im.width * s), int(im.height * s)), Image.LANCZOS).save(b, "PNG"); url = "data:image/png;base64," + base64.b64encode(b.getvalue()).decode()
            a, _, t1 = ask(url, None, 0)                       # read the new screen
            c, last, t2 = ask(url, "click the " + r["text"] + " button", 7)          # then a command; 7 tokens is about "click 412 87"
            if i: read.append(a); act.append(c); toks.append(t1.get("prompt_n", 0)); reuse.append(t2.get("cache_n", 0))
        m = st.median
        print(f"{mp} MP | read new screen {m(read):.2f}s ({m(toks):.0f} tokens) | command after that {m(act):.2f}s (max {max(act):.2f}, reused {m(reuse):.0f}) | both {m(read)+m(act):.2f}s | sample {last!r}", flush=True)
finally:
    srv.terminate()
    try: srv.wait(10)
    except subprocess.TimeoutExpired: srv.kill()
    print(f"model closed | lowest free memory {low}%")
