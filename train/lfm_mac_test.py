"""Scores and times the finished small model on this Mac, on the test pack made during training.
Usage: python lfm_mac_test.py MODEL.gguf MMPROJ.gguf testpack.zip [how many clicks per test]"""
import base64, collections, json, re, statistics as st, subprocess, sys, threading, time, urllib.request, zipfile
from pathlib import Path
from lfm_data import same_action
model, mmproj, pack = sys.argv[1:4]; N = int(sys.argv[4]) if len(sys.argv) > 4 else 60
PORT, MIN_FREE = 8091, 20
def free(): return int(re.search(r"percentage: (\d+)%", subprocess.run(["memory_pressure"], capture_output=True, text=True).stdout)[1])
start = low = free()
if start < 35: raise SystemExit(f"Only {start}% memory free; not starting.")
z = zipfile.ZipFile(pack); T = json.loads(z.read("tests.json"))
srv = subprocess.Popen(["llama-server", "-m", model, "--mmproj", mmproj, "-c", "2048", "-np", "1", "-ngl", "99", "-b", "1024", "-ub", "1024", "-cms", "0", "--image-max-tokens", "600", "--cache-ram", "0",
    "--host", "127.0.0.1", "--port", str(PORT)], stdout=open("/tmp/lfm_mac.log", "w"), stderr=subprocess.STDOUT)
def guard():
    global low
    while srv.poll() is None:
        low = min(low, free())
        if low < MIN_FREE: srv.kill(); print("guard stopped the model"); return
        time.sleep(0.5)
threading.Thread(target=guard, daemon=True).start()
MARK = None
def call(png, text, n):
    b = json.dumps({"prompt": {"prompt_string": "<|im_start|>user\n" + MARK + ("" if text is None else text + "<|im_end|>\n<|im_start|>assistant\n"), "multimodal_data": [png]}, "temperature": 0, "n_predict": n, "cache_prompt": True}).encode()
    t = time.perf_counter(); r = json.load(urllib.request.urlopen(urllib.request.Request(f"http://127.0.0.1:{PORT}/completion", b, {"Content-Type": "application/json"}), timeout=60)); return time.perf_counter() - t, r["content"].strip()
try:
    for _ in range(120):
        try: urllib.request.urlopen(f"http://127.0.0.1:{PORT}/health", timeout=1); break
        except Exception:
            if srv.poll() is not None: raise SystemExit("server stopped, see /tmp/lfm_mac.log")
            time.sleep(0.5)
    MARK = json.load(urllib.request.urlopen(f"http://127.0.0.1:{PORT}/props")).get("media_marker") or "<__media__>"
    img = lambda f: base64.b64encode(z.read(f)).decode(); by, same, read, act = collections.defaultdict(list), [], [], []
    for c in T["clicks"]:
        if len(by[c["test"]]) >= N: continue
        p = img(c["file"]); read.append(call(p, None, 0)[0]); s, a = call(p, c["text"], 12); act.append(s); m = re.match(r"(?:click|double|right) (\d{3}) (\d{3})", a); b = c["box"]
        ok = int(bool(m and b[0] <= (int(m[1]) + .5) / 1000 <= b[2] and b[1] <= (int(m[2]) + .5) / 1000 <= b[3])); by[c["test"]].append(ok); same.append(ok == c["gpu_hit"])
    miss = []
    for k, (kind, q, want) in enumerate(T["commands"]):
        p = img(T["clicks"][k // 10 % len(T["clicks"])]["file"])
        if k % 10 == 0: call(p, None, 0)
        s, a = call(p, q, 40); ok = same_action(a, want); by[kind].append(int(ok))
        if not ok: miss.append((q, want, a))
    print(Path(model).name, {k: f"{sum(v)}/{len(v)}" for k, v in by.items()})
    print(f"read a new screen {st.median(read):.2f}s | click after that {st.median(act):.3f}s (slowest {max(act):.2f}s) | same result as the GPU on {100*sum(same)/len(same):.0f}% of clicks"); [print("  miss:", m) for m in miss[:12]]
finally:
    srv.terminate()
    try: srv.wait(10)
    except subprocess.TimeoutExpired: srv.kill()
    print(f"model closed | memory free {start}% at start, {low}% at lowest")
