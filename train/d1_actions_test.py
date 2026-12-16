"""Can d1 also scroll, type, press keys and wait? python d1_actions_test.py MODEL.gguf LIST_TESTS.json [ROWS]
The model picks from the buttons on screen plus a few fixed actions. Typed words and key names are then taken from the sentence itself."""
import collections, json, random, re, statistics as st, subprocess, sys, threading, time, urllib.request
from lfm_data import test_commands, same_action, KEYS
model, lists = sys.argv[1], json.load(open(sys.argv[2])); ROWS = int(sys.argv[3]) if len(sys.argv) > 3 else 12; PORT = 8091
FIXED = {"scroll down": "show more of the page below", "scroll down a little": "move down only a tiny bit", "scroll up": "go back up the page", "scroll up a little": "move up only a tiny bit",
    "scroll to the very top": "go to the start of the page", "scroll to the very bottom": "go to the end of the page", "type text": "write the words the person dictates with the keyboard",
    "press a key": "press a named key or shortcut such as enter, escape, f5 or ctrl+c", "keep listening": "the sentence stops in the middle, or it is not a command for the computer", "not on this list": "a command for something that is not listed"}
DO = {"scroll down": "scroll down 5", "scroll down a little": "scroll down 2", "scroll up": "scroll up 5", "scroll up a little": "scroll up 2", "scroll to the very top": "scroll top", "scroll to the very bottom": "scroll bottom", "keep listening": "wait", "not on this list": "look"}
def free(): return int(re.search(r"percentage: (\d+)%", subprocess.run(["memory_pressure"], capture_output=True, text=True).stdout)[1])
if free() < 25: sys.exit(f"only {free()}% memory free, not starting")
low = [100]; srv = subprocess.Popen(["llama-server", "-m", model, "-c", "4096", "-np", "1", "-ngl", "99", "-b", "4096", "-ub", "4096", "--cache-ram", "0", "--host", "127.0.0.1", "--port", str(PORT)], stdout=open("/tmp/d1_mac.log", "w"), stderr=subprocess.STDOUT)
def watch():
    while srv.poll() is None:
        f = free(); low[0] = min(low[0], f)
        if f < 12: srv.kill(); print(f"STOPPED: only {f}% memory free", flush=True)
        time.sleep(1)
def choose(state, question, options):
    r = urllib.request.Request(f"http://127.0.0.1:{PORT}/v1/systemone", json.dumps({"state": state, "questions": {"q": {"type": "choice", "instructions": question, "criteria": options}}}).encode(), {"Content-Type": "application/json"})
    return json.load(urllib.request.urlopen(r, timeout=60))["answers"]["q"]["choice"]
def words(t): return set(re.findall(r"[a-z0-9]+", t.lower()))
def shorter(rows, said):
    w = words(said); keep = sorted(range(len(rows)), key=lambda i: (-len(words(rows[i]) & w) / max(1, len(words(rows[i]))), i))[:ROWS]; return [rows[i] for i in sorted(keep)]
NAMES = sorted(((v.lower(), k) for k, vs in KEYS.items() for v in [k, *vs]), key=lambda x: -len(x[0]))
MOD = {"command": "cmd", "cmd": "cmd", "control": "ctrl", "ctrl": "ctrl", "option": "option", "alt": "alt", "shift": "shift", "windows": "win", "win": "win"}
def keys_in(said):                                 # "press control plus shift and x" -> ctrl+shift+x
    t = " " + re.sub(r"\s+", " ", re.sub(r"\+|\bplus\b|\band\b|\bkey\b", " ", said.lower()).strip(" .")) + " "; hits = [(m.start(), MOD[m[1]]) for m in re.finditer(r"(?<= )(" + "|".join(MOD) + r")(?= )", t)]
    rest = t[hits[-1][0] + 1:].split(" ", 1)[1] if hits else t; rest = re.sub(r"^ ?key ", "", rest)
    for n, k in NAMES:
        if f" {n} " in f" {rest} ": return "+".join([m for _, m in hits] + [k])
    m = re.match(r"\s*([a-z0-9]|f\d+)(?= |$)", rest) or re.search(r" (f\d+) ", f" {rest} "); return "+".join([x for _, x in hits] + [m[1]]) if m else "+".join(x for _, x in hits)
def text_in(said):                                 # the model picks which part of the sentence is the text
    w = said.split(); o = {}
    for a in range(1, len(w)):
        for b in range(len(w), max(a, len(w) - 5), -1): o[" ".join(w[a:b])] = None
    o = dict(list(o.items())[:250])
    return choose({"the person said": said}, "The person wants some words typed on the keyboard. Which part is exactly the text to type, without the words that only ask for it?", o) if len(o) > 1 else next(iter(o), "")
def act(rows, said):
    t = time.time(); c = {r: None for r in shorter(rows, said)}; c.update(FIXED)
    got = choose({"the person said": said}, "What should the computer do now to follow what the person said?", c)
    out = DO.get(got) or ("type " + text_in(said) if got == "type text" else "key " + keys_in(said) if got == "press a key" else "click " + got); return got, out, time.time() - t
def tidy(t): return t.rstrip(" .") if t.startswith("type ") else t
try:
    threading.Thread(target=watch, daemon=True).start(); t0 = time.time()
    while True:
        try: urllib.request.urlopen(f"http://127.0.0.1:{PORT}/health", timeout=2); break
        except Exception:
            if srv.poll() is not None or time.time() - t0 > 120: sys.exit("server did not start")
            time.sleep(0.5)
    for _ in range(3): choose("save it", "What now?", {"Save": None, "Cancel": None})
    rng = random.Random(3); full = [[l[4:] for l in t[1].split("\n")] for t in lists]; ok, kind_ok, n, times, wrong = collections.Counter(), collections.Counter(), collections.Counter(), collections.defaultdict(list), []
    tests = [(k, rng.choice(full), s, w) for k, s, w in test_commands()] + [(k, full[i], s, "look" if w == "look" else "click " + full[i][int(w.split()[1]) - 1]) for i, (k, _, s, w) in enumerate(lists)]
    for k, rows, said, want in tests:
        got, out, s = act(rows, said); good = same_action(tidy(out), tidy(want)); n[k] += 1; ok[k] += good; kind_ok[k] += out.split()[0] == want.split()[0]; times[k].append(s)
        if not good: wrong.append((k, said, "wanted", want, "got", out))
    for k in n: print(f"{k:16} {ok[k]}/{n[k]} = {ok[k] / n[k]:.0%} | right kind of action {kind_ok[k]}/{n[k]} | {st.median(times[k]):.2f} s")
    print(f"all {sum(ok.values())}/{sum(n.values())} | lowest free memory {low[0]}%"); seen = collections.Counter()
    for w in wrong:
        seen[w[0]] += 1
        if seen[w[0]] <= 9: print("  ", w)
finally:
    srv.terminate()
    try: srv.wait(10)
    except subprocess.TimeoutExpired: srv.kill()
