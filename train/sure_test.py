"""How sure is the model when the thing IS on the screen, and when it is NOT? Gives the limit under which the app should say "I don't see that".
python sure_test.py SERVER MODEL MMPROJ SCREENS OUT.json     Every screenshot is asked twice: with its own instruction and with one for something that is surely not there.
The limits in app/brain/src/words.rs (sure_of) come from this."""
import base64, io, json, math, os, re, statistics as st, subprocess, sys, time, urllib.request
from PIL import Image
server, model, mmproj, folder, out = sys.argv[1:6]; P = 8091
HEAD = "<|im_start|>system\nYou control the computer. Answer only with actions.<|im_end|>\n<|im_start|>user\n"; SAID = "The person said:"; ANSWER = "<|im_end|>\n<|im_start|>assistant\n<think></think>"
ABSENT = ["click the purple elephant", "open Photoshop", "open the pod bay doors", "click the pizza", "click on the giraffe", "open the Spotify playlist", "click the checkout button", "click the flying saucer", "press the launch rocket button", "click on grandma's photo",
          "open Fortnite", "click the green dragon", "click on the weather in Tokyo", "open the garage door", "click the order a taxi button", "click the violin", "click on the banana", "open the Netflix tab", "click the snowman", "click the book a flight button",
          "click on the cat video", "open Minecraft", "click the blue whale", "press the self destruct button", "click on the birthday cake"]
def free(): return int(re.search(r"percentage: (\d+)%", subprocess.run(["memory_pressure"], capture_output=True, text=True).stdout)[1])
def fit(w, h, most, grow=1.0):
    s = min(grow, math.sqrt(most * 1024 / (w * h))); W, H = max(2, round(w * s / 32)), max(2, round(h * s / 32))
    while W * H > most: W, H = (W - 1, H) if W / H > w / h else (W, H - 1)
    while W * H < 64: W, H = W + 1, H + 1
    return W * 32, H * 32
def post(path, d=None): return json.load(urllib.request.urlopen(urllib.request.Request(f"http://127.0.0.1:{P}{path}", json.dumps(d).encode() if d else None, {"Content-Type": "application/json"}), timeout=90))
def look(im, words, most, grow=1.0):
    b = io.BytesIO(); im.resize(fit(*im.size, most, grow), Image.LANCZOS).save(b, "PNG", compress_level=1)
    r = post("/completion", {"prompt": {"prompt_string": HEAD + mark + "\n" + SAID + " " + words.replace("<", "(").replace("|", "/") + ANSWER, "multimodal_data": [base64.b64encode(b.getvalue()).decode()]}, "temperature": 0, "n_predict": 24, "n_probs": 5, "cache_prompt": True})
    toks = [(t["token"], t["logprob"], [(x["token"], round(x["logprob"], 3)) for x in t["top_logprobs"]]) for t in r["completion_probabilities"]]; m = re.match(r"(?:click|double|right|show) (\d{3}) (\d{3})", r["content"].strip()); return r["content"].strip(), toks, ((int(m[1]) + .5) / 1000, (int(m[2]) + .5) / 1000) if m else None
if free() < 30: sys.exit("not enough free memory")
srv = subprocess.Popen([server, "-m", model, "--mmproj", mmproj, "-c", "4096", "-np", "1", "-ngl", "99", "-b", "1024", "-ub", "1024", "--cache-ram", "0", "--image-max-tokens", "600", "--host", "127.0.0.1", "--port", str(P)], stdout=subprocess.DEVNULL, stderr=subprocess.STDOUT); R = []
try:
    for _ in range(300):
        try: urllib.request.urlopen(f"http://127.0.0.1:{P}/health", timeout=1); break
        except Exception: time.sleep(0.3)
    mark = post("/props").get("media_marker") or "<__media__>"; L = json.load(open(folder + "/list.json"))
    for k, (f, q, b) in enumerate(L):
        im = Image.open(os.path.join(folder, f)).convert("RGB"); w, h = im.size
        for real in (True, False):
            words = q if real else ABSENT[k % len(ABSENT)]; a, t, p = look(im, words, 600); row = {"k": k, "there": real, "words": words, "answer": a, "tokens": t}
            if p:
                cw, ch = int(.3 * w), int(.3 * h); x, y = int(min(max(0, p[0] * w - cw / 2), w - cw)), int(min(max(0, p[1] * h - ch / 2), h - ch)); a2, t2, z = look(im.crop((x, y, x + cw, y + ch)), words, 200, 1.6); e = ((x + z[0] * cw) / w, (y + z[1] * ch) / h) if z else p
                row |= {"close": a2, "close tokens": t2, "apart": math.dist(p, e), "hit": b[0] <= e[0] * w <= b[2] and b[1] <= e[1] * h <= b[3] if real else None}
            R.append(row)
        if free() < 13: sys.exit("STOPPED: memory runs low")
        if k % 20 == 19: print(k + 1, flush=True); json.dump(R, open(out, "w"))
    json.dump(R, open(out, "w"))
finally: srv.terminate()
