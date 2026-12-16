"""Test LiquidAI d1 (a model that picks from a list) on this Mac: python d1_mac_test.py MODEL.gguf TESTS.json [N] [MOST]
TESTS.json: [[kind, list as text, command, answer], ...] from list_tests(). MOST: show the model at most this many rows (0 = all of them)."""
import collections, json, re, statistics as st, subprocess, sys, threading, time, urllib.request
model, tests = sys.argv[1], json.load(open(sys.argv[2])); N = int(sys.argv[3]) if len(sys.argv) > 3 else 0; MOST = int(sys.argv[4]) if len(sys.argv) > 4 else 0
PORT = 8091; NONE = "not on this list"
def free(): return int(re.search(r"percentage: (\d+)%", subprocess.run(["memory_pressure"], capture_output=True, text=True).stdout)[1])
if free() < 25: sys.exit(f"only {free()}% memory free, not starting")
if N:                                              # the same share of every kind
    by = collections.defaultdict(list); [by[t[0]].append(t) for t in tests]; tests = [t for v in by.values() for t in v[:max(1, round(N * len(v) / len(tests)))]]
low = [100]; stopped = []
srv = subprocess.Popen(["llama-server", "-m", model, "-c", "4096", "-np", "1", "-ngl", "99", "-b", "4096", "-ub", "4096", "--cache-ram", "0", "--host", "127.0.0.1", "--port", str(PORT)], stdout=open("/tmp/d1_mac.log", "w"), stderr=subprocess.STDOUT)
def watch():                                       # never let the Mac run out of memory
    while srv.poll() is None:
        f = free(); low[0] = min(low[0], f)
        if f < 12: stopped.append(f); srv.kill(); print(f"STOPPED: only {f}% memory free", flush=True)
        time.sleep(1)
def post(body):
    r = urllib.request.Request(f"http://127.0.0.1:{PORT}/v1/systemone", json.dumps(body).encode(), {"Content-Type": "application/json"})
    return json.load(urllib.request.urlopen(r, timeout=60))
def words(t): return set(re.findall(r"[a-z0-9]+", t.lower()))
def shorter(rows, said, most):                     # rows that share a word first, then the rest in their order
    if not most or len(rows) <= most: return rows
    w = words(said); keep = sorted(range(len(rows)), key=lambda i: (-len(words(rows[i]) & w) / max(1, len(words(rows[i]))), i))[:most]
    return [rows[i] for i in sorted(keep)]
def ask(rows, said):
    c = {r: None for r in rows}; c[NONE] = "nothing on this list is what the person wants"
    t = time.time(); a = post({"state": {"the person said": said}, "questions": {"q": {"type": "choice", "instructions": "Which item on the computer screen should be clicked or opened to do what the person said?", "criteria": c}}})["answers"]["q"]
    return a["choice"], a["probabilities"], time.time() - t
try:
    threading.Thread(target=watch, daemon=True).start(); t0 = time.time()
    while True:
        try: urllib.request.urlopen(f"http://127.0.0.1:{PORT}/health", timeout=2); break
        except Exception:
            if srv.poll() is not None or time.time() - t0 > 120: sys.exit("server did not start: " + open("/tmp/d1_mac.log").read()[-1500:])
            time.sleep(0.5)
    print(f"loaded in {time.time() - t0:.1f} s, {free()}% memory free", flush=True)
    for _ in range(3): ask(["button Save", "button Cancel"], "save it")
    ok, n, times, wrong, sizes = collections.Counter(), collections.Counter(), [], [], []
    for kind, text, said, want in tests:
        all_rows = [l[4:] for l in text.split("\n")]; right = NONE if want == "look" else all_rows[int(want.split()[1]) - 1]
        rows = shorter(all_rows, said, MOST); got, p, s = ask(rows, said); times.append(s); sizes.append(len(rows)); n[kind] += 1; ok[kind] += got == right
        if got != right: wrong.append((kind, said, "wanted", right, "got", got, f"{p[got]:.2f}", f"{p.get(right, -1):.2f}"))
    for k in n: print(f"{k:16} {ok[k]}/{n[k]} = {ok[k] / n[k]:.0%}")
    q = sorted(times); print(f"all {sum(ok.values())}/{sum(n.values())} | time per pick: middle {st.median(q):.3f} s, slowest 10% over {q[int(len(q) * .9)]:.3f} s | rows shown {st.median(sizes):.0f} | lowest free memory {low[0]}%")
    rss = int(subprocess.run(["ps", "-o", "rss=", "-p", str(srv.pid)], capture_output=True, text=True).stdout or 0); print(f"server memory {rss / 1024:.0f} MB")
    for w in wrong[:45]: print("  ", w)
finally:
    srv.terminate()
    try: srv.wait(10)
    except subprocess.TimeoutExpired: srv.kill()
