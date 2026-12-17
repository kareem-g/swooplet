"""Follows the model page on this computer: runs its examples against llama-server and writes down the answers and the times."""
import json, os, platform, re, subprocess, sys, time, urllib.request
URL = "http://127.0.0.1:8091"; started = time.time()
while True:
    try:
        urllib.request.urlopen(URL + "/health", timeout=5); break
    except Exception:
        if time.time() - started > 1200: sys.exit("the engine did not start")
        time.sleep(2)
print(f"engine ready after {time.time() - started:.0f} s (with the download)")
TRY = [(["list", "save the file"], r"key save|click 003"), (["list", "set the volume to 50"], r"set 006 50"), (["hear", "examples/command.wav"], r"set 006 50"),
       (["screen", "examples/screen.png", "click the seven button"], (884, 212)), (["screen", "examples/screen.png", "press the equals key"], (1046, 374)),
       (["write", "a grocery list of milk, eggs and bread"], r"(?i)(.*milk)[\s\S]*eggs[\s\S]*bread")]
rows, bad = [], 0
for a, want in TRY:
    t = time.time(); p = subprocess.run([sys.executable, "swooplet.py", *a], capture_output=True, text=True, encoding="utf-8"); t = time.time() - t; got = p.stdout.strip() or p.stderr.strip()[-200:]
    if isinstance(want, tuple): n = [int(x) for x in re.findall(r"\d+", got)]; ok = len(n) == 2 and abs(n[0] - want[0]) < 24 and abs(n[1] - want[1]) < 24
    else: ok = bool(re.match(want, got))
    bad += not ok; rows.append(f"| `{' '.join(a)}` | `{' / '.join(got.split(chr(10)))}` | {'right' if ok else 'WRONG'} | {t:.1f} s |")
about = f"{platform.system()} {platform.release()} {platform.machine()}, {os.cpu_count()} cores"
text = f"### {about}\n\n| Command | Answer | | Time |\n|---|---|---|---|\n" + "\n".join(rows) + "\n"; print(text)
if os.environ.get("GITHUB_STEP_SUMMARY"): open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8").write(text)
sys.exit(1 if bad else 0)
