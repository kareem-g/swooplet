"""All-in-one test: can ONE model hear, pick from the list of buttons, scroll, type, press keys and write? Nothing here is trained.
python omni_mac_test.py MODEL.gguf MMPROJ.gguf LIST_TESTS.json PART    PART: typed | voice | write   (voice needs a folder of wavs: 5th argument)"""
import base64, collections, json, os, random, re, statistics as st, subprocess, sys, threading, time, urllib.request
from lfm_data import test_commands, same_action
model, mmproj, lists, part = sys.argv[1], sys.argv[2], json.load(open(sys.argv[3])), sys.argv[4]; PORT = 8091; WAVS = sys.argv[5] if len(sys.argv) > 5 else None
RULES = """You control a computer for a person. You get the numbered list of what is on the screen, then what the person said. Answer with one action and nothing else:
click NNN = click or open the list item with that number
scroll down 5, scroll down 2 (a little), scroll up 5, scroll up 2 (a little), scroll top, scroll bottom = move the page
type WORDS = type exactly the words the person dictates
key NAME = press a key or shortcut, like key enter, key escape, key f5, key ctrl+c, key cmd+shift+t
write = the person wants you to compose a text yourself, like an email or a list
look = a command for something that is not on the list
wait = the sentence stops in the middle, or it is not a command
Examples: "open up the music app" when the list has "014 app Music" = click 014. "go further down" = scroll down 5. "type good morning everyone" = type good morning everyone. "hit control s" = key ctrl+s. "click on the" = wait."""
WRITER = "You write text that is typed straight into the app the person has open. Reply with only that text, with no introduction, no explanation and no markdown. Use exactly what the person gave you and keep it short. Lists have one item per line. Emails start with the greeting and end with a short closing. Never invent names, times or facts; leave them out."
ASKS = ["make me a grocery list of milk, eggs, bread and two kilos of chicken", "make me a grocery list for a pasta dinner for four people", "write an email to my boss saying I'm sick today and can't come in", "write an email to Sam saying I'll be ten minutes late to the meeting",
    "write a to do list for moving to a new apartment", "write a happy birthday message for my mom", "write a short note that the wifi password is blue horse 42", "write two sentences about why offline apps are good"]
def free(): return int(re.search(r"percentage: (\d+)%", subprocess.run(["memory_pressure"], capture_output=True, text=True).stdout)[1])
if free() < 28: sys.exit(f"only {free()}% memory free, not starting")
low = [100]; use = {"cpu": [], "gpu": [], "mem": []}; STEP = 2 if part == "voice" else 1; srv = subprocess.Popen(["llama-server", "-m", model, *(["--mmproj", mmproj] if part == "voice" else []), "-c", "4096", "-np", "1", "-ngl", "99", "-b", "1024", "-ub", "1024", "-cms", "0", "--cache-ram", "0", "--jinja", "--reasoning", "off", "--host", "127.0.0.1", "--port", str(PORT)], stdout=open("/tmp/omni_mac.log", "w"), stderr=subprocess.STDOUT)
def watch():                                       # never let the Mac run out of memory
    while srv.poll() is None:
        f = free(); low[0] = min(low[0], f)
        p = subprocess.run(["ps", "-o", "rss=,%cpu=", "-p", str(srv.pid)], capture_output=True, text=True).stdout.split(); g = re.search(r'"Device Utilization %"=(\d+)', subprocess.run(["ioreg", "-r", "-d", "1", "-c", "IOAccelerator"], capture_output=True, text=True).stdout)
        if len(p) == 2: use["mem"].append(int(p[0]) / 1024); use["cpu"].append(float(p[1]))
        if g: use["gpu"].append(int(g[1]))
        if f < 12: srv.kill(); print(f"STOPPED: only {f}% memory free", flush=True)
        time.sleep(1)
def post(path, body): return json.load(urllib.request.urlopen(urllib.request.Request(f"http://127.0.0.1:{PORT}{path}", json.dumps(body).encode(), {"Content-Type": "application/json"}), timeout=90))
def grammar(n):
    nums = " | ".join(f'"{i:03d}"' for i in range(1, n + 1))
    return f'root ::= "click " num | "scroll " ("down 5" | "down 2" | "up 5" | "up 2" | "top" | "bottom") | "type " [^\\n]+ | "key " [a-z0-9+]+ | "write" | "look" | "wait"\nnum ::= {nums}'
def ask(prompt, n, g=None, sound=None):
    b = {"prompt": {"prompt_string": prompt, "multimodal_data": [sound]} if sound else prompt, "temperature": 0, "n_predict": n, "cache_prompt": True, "stop": ["<|im_end|>"]}
    if g: b["grammar"] = g
    t = time.perf_counter(); r = post("/completion", b); return r["content"].strip(), time.perf_counter() - t, r
def tidy(t): return t.rstrip(" .") if t.startswith("type ") else t
try:
    threading.Thread(target=watch, daemon=True).start(); t0 = time.time()
    while True:
        try: urllib.request.urlopen(f"http://127.0.0.1:{PORT}/health", timeout=2); break
        except Exception:
            if srv.poll() is not None or time.time() - t0 > 120: sys.exit("server did not start: " + open("/tmp/omni_mac.log").read()[-1200:])
            time.sleep(0.3)
    print(f"loaded in {time.time() - t0:.1f} s, {free()}% memory free", flush=True); mark = json.load(urllib.request.urlopen(f"http://127.0.0.1:{PORT}/props")).get("media_marker") or "<__media__>"
    def template(system, user):                    # the model's own chat format, cut where the list goes and where the words go
        p = post("/apply-template", {"messages": [{"role": "system", "content": system}, {"role": "user", "content": user}], "chat_template_kwargs": {"enable_thinking": False}})["prompt"]; return p
    if part == "write":
        for a in ASKS:
            out, s, r = ask(template(WRITER, a), 220); k = r["timings"]; print(f"\n>>> {a}\n[first word {k['prompt_ms'] / 1000:.2f} s, all {s:.1f} s, {k['predicted_per_second']:.0f} tokens/s]\n{out}")
    else:
        whole = template(RULES, "On screen:\n@LIST@\n\nThe person said: @SAID@"); a, rest = whole.split("@LIST@"); b, c = rest.split(" @SAID@"); ask(a, 0)          # no space at the end, or the list has to be read again
        rng = random.Random(3); full = [t[1] for t in lists]; tests = [(k, rng.choice(full), s, w) for k, s, w in test_commands()] + [(k, l, s, w) for k, l, s, w in lists]
        ok, kind_ok, n, read, act, wrong = collections.Counter(), collections.Counter(), collections.Counter(), [], collections.defaultdict(list), []
        for i, (k, l, said, want) in enumerate(tests):
            if i % STEP: continue
            g = grammar(len(l.split("\n"))); sound = None
            if part == "voice":
                f = os.path.join(WAVS, f"{i}.wav")
                if not os.path.exists(f): continue
                sound = base64.b64encode(open(f, "rb").read()).decode()
            read.append(ask(a + l + b, 0)[1]); got, s, _ = ask(a + l + b + (f"<|vision_start|>{mark}<|vision_end|>" if sound else " " + said) + c, 60, g, sound)          # the list is read before the person speaks
            good = same_action(tidy(got), tidy(want)); n[k] += 1; ok[k] += good; kind_ok[k] += got.split()[:1] == want.split()[:1]; act[k].append(s)
            if not good: wrong.append((k, said, "wanted", want, "got", got))
        for k in n: print(f"{k:16} {ok[k]}/{n[k]} = {ok[k] / n[k]:.0%} | right kind of action {kind_ok[k]}/{n[k]} | {st.median(act[k]):.2f} s")
        print(f"all {sum(ok.values())}/{sum(n.values())} | reading a new list {st.median(read):.2f} s, answer after that {st.median([x for v in act.values() for x in v]):.2f} s"); seen = collections.Counter()
        for w in wrong:
            seen[w[0]] += 1
            if seen[w[0]] <= 8: print("  ", w)
    print(f"usage while working: memory up to {max(use['mem']):.0f} MB, processor {st.mean(use['cpu']):.0f}% of one core, graphics chip {st.mean(use['gpu'] or [0]):.0f}% | lowest free memory {low[0]}%")
finally:
    srv.terminate()
    try: srv.wait(10)
    except subprocess.TimeoutExpired: srv.kill()
