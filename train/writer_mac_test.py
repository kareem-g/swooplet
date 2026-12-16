"""Can a small offline model write lists and emails? python writer_mac_test.py MODEL.gguf  Prints what it writes, how soon the first word comes and how fast it goes."""
import json, re, subprocess, sys, threading, time, urllib.request
PORT = 8091; model = sys.argv[1]
RULES = "You write text that is typed straight into the app the person has open. Reply with only that text, with no introduction, no explanation and no markdown. Use exactly what the person gave you and keep it short. Lists have one item per line. Emails start with the greeting and end with a short closing. Never invent names, times or facts; leave them out."
ASKS = ["make me a grocery list of milk, eggs, bread and two kilos of chicken", "make me a grocery list for a pasta dinner for four people", "write an email to my boss saying I'm sick today and can't come in",
    "write an email to Sam saying I'll be ten minutes late to the meeting", "reply to this email politely and say no thanks to the offer", "write a to do list for moving to a new apartment", "write a happy birthday message for my mom",
    "write a short note that the wifi password is blue horse 42", "add butter, rice and tomatoes to the list", "write two sentences about why offline apps are good"]
def free(): return int(re.search(r"percentage: (\d+)%", subprocess.run(["memory_pressure"], capture_output=True, text=True).stdout)[1])
if free() < 25: sys.exit(f"only {free()}% memory free, not starting")
low = [100]; srv = subprocess.Popen(["llama-server", "-m", model, "-c", "2048", "-np", "1", "-ngl", "99", "--cache-ram", "0", "--host", "127.0.0.1", "--port", str(PORT)], stdout=open("/tmp/writer_mac.log", "w"), stderr=subprocess.STDOUT)
def watch():
    while srv.poll() is None:
        f = free(); low[0] = min(low[0], f)
        if f < 12: srv.kill(); print(f"STOPPED: only {f}% memory free", flush=True)
        time.sleep(1)
def write(ask):
    t = time.time(); first = None; out = ""; n = 0
    r = urllib.request.Request(f"http://127.0.0.1:{PORT}/v1/chat/completions", json.dumps({"messages": [{"role": "system", "content": RULES}, {"role": "user", "content": ask}], "temperature": 0.1, "max_tokens": 220, "stream": True}).encode(), {"Content-Type": "application/json"})
    for line in urllib.request.urlopen(r, timeout=90):
        if not line.startswith(b"data: {"): continue
        c = (json.loads(line[6:]).get("choices") or [{}])[0].get("delta", {}).get("content")
        if c: first = first or time.time() - t; out += c; n += 1
    return out, first or 0, time.time() - t, n
try:
    threading.Thread(target=watch, daemon=True).start(); t0 = time.time()
    while True:
        try: urllib.request.urlopen(f"http://127.0.0.1:{PORT}/health", timeout=2); break
        except Exception:
            if srv.poll() is not None or time.time() - t0 > 120: sys.exit("server did not start")
            time.sleep(0.2)
    print(f"loaded in {time.time() - t0:.1f} s"); write("hi")
    for a in ASKS:
        out, first, s, n = write(a); print(f"\n>>> {a}\n[first word {first:.2f} s, all {s:.1f} s, {n / max(s - first, .01):.0f} tokens/s]\n{out.strip()}")
    print(f"\nlowest free memory {low[0]}% | server memory {int(subprocess.run(['ps', '-o', 'rss=', '-p', str(srv.pid)], capture_output=True, text=True).stdout or 0) / 1024:.0f} MB")
finally:
    srv.terminate()
    try: srv.wait(10)
    except subprocess.TimeoutExpired: srv.kill()
