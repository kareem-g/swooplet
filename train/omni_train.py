# The all-in-one Swooplet: LFM3-Omni-2B (LiquidAI) taught to control a computer. Runs on Kaggle with both GPUs (see build_omni.py):
#   SWOOPLET='{"TRAIN_MINUTES": 180}' torchrun --nproc_per_node 2 omni_train.py
# One A100: add "BF16": true, "ACCUM": 16, "SAVE_MEMORY": false, "OUT": "folder that survives", "INPUT": "folder with the data" (see swooplet_A100.ipynb).
# "RESUME": true goes on after a disconnect, from the newest save in OUT.
# It learns from: screenshots (GroundCUA, AgentNet, Screen2AX), numbered lists of what is on the screen, and spoken commands (voice_make.py).
# Only small add-on weights (LoRA) are trained; at the end they are added into the original file, so every name in it stays the same.
import os, sys, json, math, random, re, time, hashlib, subprocess, shutil, io, gc, threading, collections, glob
from pathlib import Path
from concurrent.futures import ThreadPoolExecutor
SMOKE = os.environ.get("SWOOPLET_SMOKE")          # local code test only: tiny random model
G = json.loads(os.environ.get("SWOOPLET", "{}")); RANK, WORLD = int(os.environ.get("RANK", 0)), int(os.environ.get("WORLD_SIZE", 1)); MAIN = RANK == 0
os.environ.update(TOKENIZERS_PARALLELISM="false", USE_HUB_KERNELS="NO", HF_HUB_DISABLE_PROGRESS_BARS="1", PYTORCH_CUDA_ALLOC_CONF="expandable_segments:True", PYTORCH_ALLOC_CONF="expandable_segments:True")
HF, DATASET = "https://huggingface.co", "ServiceNow/GroundCUA"; BASE, REV = "LiquidAI/LFM3-Omni-2B", "8a1db8d1217a2d50931d2b2e65038c9b362e2a83"
TRAIN_MINUTES, MAX_TOKENS, ACCUM = G.get("TRAIN_MINUTES", 30), 80 if SMOKE else G.get("MAX_TOKENS", 600), G.get("ACCUM", 8)        # picture size: 600 blocks of 32x32 = about 0.6 megapixels
LR, LR_VISION, R, SEED = G.get("LR", 2e-4), G.get("LR_VISION", 1e-4), G.get("R", 32), 7; CLICKS = G.get("CLICKS", 12)
SHARE = {"picture": 0.62, "list": 0.18, "voice": 0.15, "keep": 0.05, **G.get("SHARE", {})}
WORK = Path(SMOKE) if SMOKE else Path("/tmp/swooplet"); OUT = WORK / "out" if SMOKE else Path(G.get("OUT", "/kaggle/working/out")); HALF = "bfloat16" if G.get("BF16") else "float16"
for d in (WORK, OUT): d.mkdir(parents=True, exist_ok=True)
sys.path.insert(0, str(Path(__file__).parent))
import numpy as np, requests, torch, torch.distributed as dist
from PIL import Image
from lfm_data import list_tests, click_command, real_click, other_command, test_commands, spoken_name, speak, TEST_CLICK, WORDS
from omni_data import omni_task, omni_tests, write_command, two_steps, right, SHOW, TELL, TELL_TEST, WRITE_TEST, WRITER
from tool_data import other_tool
Image.MAX_IMAGE_PIXELS = None; DEVICE = "cuda" if torch.cuda.is_available() else "cpu"; assert SMOKE or DEVICE == "cuda", "No GPU"
if DEVICE == "cuda": torch.cuda.set_device(int(os.environ.get("LOCAL_RANK", 0)))
if WORLD > 1:
    from datetime import timedelta
    dist.init_process_group("nccl" if DEVICE == "cuda" else "gloo", timeout=timedelta(hours=3))
def say(*a):
    if MAIN: print(*a, flush=True)
def in_turn(fn):                                   # the first GPU's process downloads, the other then finds the files there
    if MAIN: out = fn()
    if WORLD > 1: dist.barrier()
    return out if MAIN else fn()
def merge(d):
    if WORLD == 1: return d
    parts = [None] * WORLD; dist.all_gather_object(parts, d); return {k: v for p in parts for k, v in p.items()}
say("GPU:", WORLD, "x", torch.cuda.get_device_name(0) if DEVICE == "cuda" else "cpu", "|", TRAIN_MINUTES, "minutes | settings", G)

# ---------- screenshots ----------
def fetch(url, dest, tries=5):
    dest = Path(dest)
    if dest.exists(): return dest
    dest.parent.mkdir(parents=True, exist_ok=True); tmp = dest.with_name(f"{dest.name}.{os.getpid()}.{threading.get_ident()}.part")
    for i in range(tries):
        try:
            with requests.get(url, stream=True, timeout=60) as r:
                r.raise_for_status()
                with open(tmp, "wb") as f:
                    for c in r.iter_content(1 << 20): f.write(c)
            tmp.rename(dest); return dest
        except requests.RequestException:
            if i == tries - 1: raise
            time.sleep(min(60, 4 * 2 ** i))
def load_rows():
    if SMOKE: return json.loads((WORK / "rows.json").read_text())
    import tarfile
    with tarfile.open(fetch(f"{HF}/datasets/{DATASET}/resolve/main/instruction_tuning.tar.gz", WORK / "it.tar.gz")) as t: return [r for m in t if m.isfile() and m.name.endswith(".json") for r in json.load(t.extractfile(m))]
def usable(r): x1, y1, x2, y2 = r["bbox"]; return bool(r.get("instruction")) and x2 - x1 >= 6 and y2 - y1 >= 6
def is_heldout(i): return int(hashlib.sha256(i.encode()).hexdigest(), 16) % 25 == 0   # same split as every round
rng = random.Random(SEED); rows = [r for r in in_turn(load_rows) if "bbox" in r and usable(r)]; rows.sort(key=lambda r: (r["id"], r["instruction"])); by_app = {}
for r in rows: by_app.setdefault((is_heldout(r["id"]), r["platform"]), []).append(r)
def balanced(held, n):                             # always picks the same 200 test clicks
    pools = [list(v) for (h, _), v in sorted(by_app.items()) if h == held]
    for p in pools: rng.shuffle(p)
    out = []
    while pools and len(out) < n: pools = [p for p in pools if p]; out += [p.pop() for p in pools]
    return out[:n]
balanced(False, 6000); held_rows = balanced(True, 200)
if SMOKE: held_rows = [r for r in rows if (WORK / "images" / r["platform"] / f"{r['id']}.png").exists()][:2]
screens, names_on = collections.defaultdict(list), collections.defaultdict(collections.Counter)
for r in rows:
    names_on[r["id"]][str(r.get("text") or "").strip().lower()] += 1
    if SMOKE or not is_heldout(r["id"]): screens[r["id"]].append(r)
apps = collections.defaultdict(list)
for i, v in screens.items(): apps[v[0]["platform"]].append(i)
for v in apps.values(): rng.shuffle(v)
order, left = [], [v for _, v in sorted(apps.items())]
while left: left = [p for p in left if p]; order += [p.pop() for p in left]
TEXTS = list({r["text"].strip() for r in rows[::7] if 2 < len(str(r.get("text") or "").strip()) < 40 and str(r["text"]).isascii() and "\n" not in str(r["text"])})[:40000]
pools = collections.defaultdict(list)
for v in screens.values(): pools[v[0]["platform"]] += [r for r in v if str(r.get("text") or "").strip()]
list_keys = sorted(k for k, v in pools.items() if SMOKE or len({str(r["text"]).lower() for r in v}) >= 30); del rows, by_app; gc.collect()
say(len(order), "training screenshots with", sum(len(v) for v in screens.values()), "elements |", len(held_rows), "held-out clicks")
def image_path(r): return WORK / "images" / r["platform"] / f"{r['id']}.png"
def get_image(r):
    from urllib.parse import quote
    return fetch(f"{HF}/datasets/{DATASET}/resolve/main/images/{quote(r['platform'])}/{r['id']}.png", image_path(r))
mac, mac_test = {}, []                             # real Mac screenshots (Screen2AX-Task, Apache-2.0)
def load_mac():
    import pyarrow.parquet as pq
    d = WORK / "mac"; d.mkdir(exist_ok=True)
    for k in range(3):
        for b in pq.ParquetFile(fetch(f"{HF}/datasets/macpaw-research/Screen2AX-Task/resolve/main/data/train-0000{k}-of-00003.parquet", d / f"{k}.parquet")).iter_batches(64):
            for r in b.to_pylist():
                img = r["image"]["bytes"]; h = hashlib.sha256(img).hexdigest(); p = d / f"{h}.png"; box = [r["x1"], r["y1"], r["x2"], r["y2"]]
                if not p.exists(): p.write_bytes(img)
                if box[2] - box[0] >= 4 and box[3] - box[1] >= 4 and r["command"]: mac.setdefault(h, []).append((p, box, r["command"], r["visual_description"]))
    for h in sorted(mac):
        if int(h, 16) % 20 == 0: mac_test.extend(mac.pop(h)[:2])
if not SMOKE: in_turn(load_mac); say(len(mac), "Mac screenshots,", len(mac_test), "held-out Mac clicks")
real, real_test = [], []                           # clicks that people really made on Mac and Windows (AgentNet, MIT), prepared by agentnet_prep.py
def find(name): return [Path(x) for x in glob.glob(f"{G.get('INPUT', '/kaggle/input')}/**/{name}", recursive=True)]
def real_picture(p):
    with open(real_dir / p[0], "rb") as f: f.seek(p[1]); return Image.open(io.BytesIO(f.read(p[2])))
def real_box(c, w, h, k=1.0): return (max(0, (c[1] - .012 * k) * w), max(0, (c[2] - .012 * k) * h), min(w, (c[1] + .012 * k) * w), min(h, (c[2] + .012 * k) * h))
if f := find("agentnet.jsonl"):
    real_dir = f[0].parent
    for l in open(f[0]):
        d = json.loads(l)
        if int(hashlib.sha256(d["task"].encode()).hexdigest(), 16) % 40: real.append(d)
        elif d["os"] == "mac": real_test.append(d)
    for v in (real, real_test): v.sort(key=lambda d: d["pic"]); random.Random(SEED).shuffle(v)
    real_test = real_test[:200]
    def write_tests():
        (WORK / "real_test").mkdir(exist_ok=True)
        for k, d in enumerate(real_test): real_picture(d["pic"]).save(WORK / "real_test" / f"{k}.png")
    in_turn(write_tests); say(len(real), "pictures with clicks by people,", sum(len(d["clicks"]) for d in real), "clicks |", len(real_test), "held out")
else: assert SMOKE or not G.get("NEED_REAL", 1), "the prepared AgentNet data is not attached to this notebook"

# ---------- spoken commands ----------
voice, TESTS_TEXT = [], []
if f := find("voice.jsonl"):
    import soundfile as sf
    voice_dir = f[0].parent; voice = [json.loads(l) for l in open(f[0])]; TESTS_TEXT = json.loads((voice_dir / "tests.json").read_text())
    say(len(voice), "lists with", sum(len(v["turns"]) for v in voice), "spoken commands |", len(TESTS_TEXT), "tests,", sum(t[4] is not None for t in TESTS_TEXT), "of them spoken")
else: assert SMOKE or not G.get("NEED_VOICE", 1), "the spoken commands are not attached to this notebook"
def sound(where):
    with open(voice_dir / f"voice_{where[0]}.bin", "rb") as f: f.seek(where[1]); b = f.read(where[2])
    return np.asarray(sf.read(io.BytesIO(b), dtype="float32")[0])
def rough(x, rng):                                 # like a real microphone: louder or softer, some noise, a little silence around it
    g = np.random.default_rng(rng.randrange(1 << 30)); x = np.concatenate([np.zeros(rng.randint(0, 4800), np.float32), x, np.zeros(rng.randint(0, 8000), np.float32)]) * rng.uniform(0.2, 1.2)
    if rng.random() < 0.7: n = np.cumsum(g.standard_normal(len(x))) if rng.random() < 0.4 else g.standard_normal(len(x)); n = n - n.mean(); x = x + n / (n.std() + 1e-6) * (x.std() + 1e-4) * 10 ** (-rng.uniform(8, 35) / 20)
    return np.clip(x, -1, 1).astype(np.float32)
if not TESTS_TEXT: lt = list_tests([r for r in held_rows if r["platform"] in pools], pools); ls = [t[1] for t in lt] or ["001 button Save"]; TESTS_TEXT = [[k, random.Random(3).choice(ls), q, a, None, None] for k, q, a in test_commands()] + [[*t, None, None] for t in lt + omni_tests([], pools)]
held_text = {l[5:] for t in TESTS_TEXT for l in t[3].split("\n") if l.startswith("type ")}; held_said = {t[2].strip().lower() for t in TESTS_TEXT}
def allowed(q, a): return not any(l[5:] in held_text for l in a.split("\n") if l.startswith("type ") and len(l) > 12) and q.strip().lower() not in held_said

# ---------- model ----------
from transformers import AutoProcessor, AutoConfig, AutoModelForMultimodalLM
def get_base():
    if SMOKE: return WORK / "base"
    from huggingface_hub import snapshot_download
    return Path(snapshot_download(BASE, revision=REV, local_dir=WORK / "base"))
base = in_turn(get_base); processor = AutoProcessor.from_pretrained(base, trust_remote_code=True); tok = processor.tokenizer
if SMOKE: model = AutoModelForMultimodalLM.from_config(AutoConfig.from_pretrained(base, trust_remote_code=True), trust_remote_code=True).float()
else:
    model, info = AutoModelForMultimodalLM.from_pretrained(base, dtype=getattr(torch, HALF), trust_remote_code=True, use_kernels=False, output_loading_info=True)
    assert not [k for k in info["missing_keys"] if "lm_head" not in k] and not info["unexpected_keys"], info
model.to(DEVICE).requires_grad_(False)
class Lora(torch.nn.Module):                       # original layer + small trained part
    on = True
    def __init__(self, old, r, k):
        super().__init__(); self.old = old; self.in_features, self.out_features = old.in_features, old.out_features; self.a = torch.nn.Parameter(torch.empty(r, old.in_features, device=DEVICE)); self.b = torch.nn.Parameter(torch.zeros(old.out_features, r, device=DEVICE)); torch.nn.init.kaiming_uniform_(self.a, a=math.sqrt(5)); self.k = k
    @property
    def weight(self): return self.old.weight
    def forward(self, x):
        y = self.old(x)
        return y + ((x.to(self.a.dtype) @ self.a.T) @ self.b.T * self.k).to(y.dtype) if Lora.on else y
    def delta(self): return (self.b @ self.a).float() * self.k
TARGET = re.compile(r"model\.(language_model|vision_tower)\..*\.(q_proj|k_proj|v_proj|o_proj|in_proj|out_proj|w1|w2|w3)$|model\.multi_modal_projector\.linear_[12]$"); lora = {}
for n, m in list(model.named_modules()):
    if TARGET.match(n) and isinstance(m, torch.nn.Linear): lora[n] = Lora(m, R, G.get("ALPHA", 32) / R); setattr(model.get_submodule(n.rsplit(".", 1)[0]), n.rsplit(".", 1)[1], lora[n])
assert len(lora) > 10, "nothing to train"
if WORLD > 1: [dist.broadcast(p.data, 0) for m in lora.values() for p in (m.a, m.b)]
AGAIN = bool(G.get("RESUME")) and (OUT / "resume.pt").exists()
if AGAIN or G.get("START_FROM"):
    from safetensors.torch import load_file
    found = [OUT / "swooplet_lora.safetensors"] if AGAIN else find(G["START_FROM"]); assert found, "START_FROM was not found in INPUT"
    sd = load_file(found[0]); [(m.a.data.copy_(sd[n + ".a"]), m.b.data.copy_(sd[n + ".b"])) for n, m in lora.items()]; say("going on from", found[0])
if G.get("SAVE_MEMORY", True): model.gradient_checkpointing_enable(gradient_checkpointing_kwargs={"use_reentrant": False})
say(len(lora), "layers get a trained part,", round(sum(m.a.numel() + m.b.numel() for m in lora.values()) / 1e6, 1), "million numbers")
ids = lambda s: tok(s, add_special_tokens=False)["input_ids"]
NUM = torch.tensor([ids(f" {n:03d}")[-1] for n in range(1000)]); NUM_OF = {t: n for n, t in enumerate(NUM.tolist())}; assert len(NUM_OF) == 1000 and len(ids(" 087")) == 2, "numbers are not single tokens"

def fit(w, h, most=None, grow=1.0):                # same size the app will send: multiples of 32, at most MAX_TOKENS blocks
    most = most or MAX_TOKENS; s = min(grow, math.sqrt(most * 1024 / (w * h))); W, H = max(2, round(w * s / 32)), max(2, round(h * s / 32))
    while W * H > most: W, H = (W - 1, H) if W / H > w / h else (W, H - 1)
    while W * H < 64: W, H = W + 1, H + 1           # the model's own smallest picture
    return W * 32, H * 32
SYSTEM = "You control the computer. Answer only with actions."
HEAD = f"{tok.bos_token}<|im_start|>system\n{SYSTEM}<|im_end|>\n<|im_start|>user\n"; FREE = f"{tok.bos_token}<|im_start|>user\n"; COMPOSE = f"{tok.bos_token}<|im_start|>system\n{WRITER}<|im_end|>\n<|im_start|>user\n"; SAID = "The person said:"
ANSWER = "<|im_end|>\n<|im_start|>assistant\n<think></think>"; NEXT = "\n<|im_start|>user\n" + SAID; END = ids("<|im_end|>")
want = processor.apply_chat_template([{"role": "system", "content": SYSTEM}, {"role": "user", "content": "On screen:\nX\n\nThe person said: hello"}], add_generation_prompt=True, tokenize=False)
assert want == HEAD + "On screen:\nX\n\n" + SAID + " hello" + ANSWER, (want, "the chat format is different from what is trained")
def safe_text(s): return s.replace("<", "(").replace("|", "/")
VS, VE, IMG, AUD = ids("<|vision_start|>"), ids("<|vision_end|>"), model.config.image_token_id, model.config.audio_token_id
def see(img, most=None, grow=1.0):
    img = img.convert("RGB"); img = img.resize(fit(*img.size, most, grow), Image.LANCZOS); o = processor.image_processor(images=[img], return_tensors="pt"); g = o["image_grid_thw"][0].tolist()
    assert g == [1, img.height // 16, img.width // 16], (g, img.size); return o, VS + [IMG] * (g[1] * g[2] // 4) + VE
def hear(x):
    o = processor.feature_extractor(x, sampling_rate=16000, return_tensors="pt"); n = processor.feature_extractor.num_encoder_tokens(int(o["feature_attention_mask"].sum())); return o, VS + [AUD] * int(n) + VE
def xy(box, w, h): return min(999, max(0, int(1000 * (box[0] + box[2]) / 2 / w))), min(999, max(0, int(1000 * (box[1] + box[3]) / 2 / h)))
def start(img, most=None, grow=1.0):               # everything before the person speaks: a picture or a list of what is on the screen
    if isinstance(img, str): return {}, ids(HEAD + "On screen:\n" + img.replace("<", "(") + "\n\n" + SAID)
    o, seq = see(img, most, grow); return {"pixel_values": o["pixel_values"], "image_grid_thw": o["image_grid_thw"]}, ids(HEAD) + seq + ids("\n" + SAID)
def build(img, turns, size=None, most=None, grow=1.0):     # turns: (command as text or sound, answer, box or None)
    o, seq = start(img, most, grow); lab, soft, snd = [-100] * len(seq), [(-1, 0.0)] * len(seq), []
    for k, (q, a, box) in enumerate(turns):
        if isinstance(q, str): pre = ids(" " + safe_text(q) + ANSWER)
        else: s, t = hear(q); snd.append(s); pre = t + ids(ANSWER)
        pre = (ids(NEXT) if k else []) + pre; out = ids(a) + END; s = [(-1, 0.0)] * len(out); seq += pre + out; lab += [-100] * len(pre) + out
        if box:                                    # a near miss is nearly right: spread the target over the element
            for j, c, span in zip([j for j, t in enumerate(out) if t in NUM_OF][:2], xy(box, *size), ((box[2] - box[0]) / size[0], (box[3] - box[1]) / size[1])): assert NUM_OF[out[j]] == c; s[j] = (c, min(12.0, max(1.5, span * 1000 / 6)))
        soft += [(-1, 0.0)] * len(pre) + s
    if snd:
        L = max(s["input_features"].shape[-1] for s in snd); p = lambda v, e: torch.nn.functional.pad(v, (0, L - v.shape[-1]), value=e)
        o["input_features"] = torch.cat([p(s["input_features"], 0.0) for s in snd]); o["feature_attention_mask"] = torch.cat([p(s["feature_attention_mask"], 0) for s in snd])
    return {"input_ids": torch.tensor([seq]), "labels": torch.tensor([lab]), "center": torch.tensor([[c for c, _ in soft]]), "sigma": torch.tensor([[g for _, g in soft]]), **o}

CLOSE, CLOSE_TOKENS, CLOSE_GROW, SMALL_LOOK = G.get("CLOSE", 0.4), 200, 1.6, 0.5       # the app looks twice: the whole screen, then a close-up around the first answer
def view(img, els, rng):
    r, (w, h) = rng.random(), img.size
    if r < CLOSE and els:
        f = rng.uniform(0.2, 0.45); cw, ch = int(f * w), int(f * h); b = rng.choice(els)[2]
        x, y = (int(min(max(0, (b[k] + b[k + 2]) / 2 - c * rng.uniform(0.12, 0.88)), full - c)) for k, c, full in ((0, cw, w), (1, ch, h))); part = (x, y, x + cw, y + ch); least = 1; size = (rng.randint(110, 300), rng.uniform(1.0, CLOSE_GROW))
    elif r < CLOSE + 0.12:
        f, g = rng.uniform(0.5, 1), rng.uniform(0.5, 1); x, y = int(rng.random() * (1 - f) * w), int(rng.random() * (1 - g) * h); part = (x, y, x + int(f * w), y + int(g * h)); least = min(3, len(els)); size = (None, 1.0)
    else: return img, els, (rng.randint(MAX_TOKENS * 2 // 5, MAX_TOKENS) if rng.random() < SMALL_LOOK else None, 1.0)
    inside = [(q, a, (b[0] - part[0], b[1] - part[1], b[2] - part[0], b[3] - part[1])) for q, a, b in els if b[0] >= part[0] and b[1] >= part[1] and b[2] <= part[2] and b[3] <= part[3]]
    return (img.crop(part), inside, size) if len(inside) >= max(1, least) else (img, els, (None, 1.0))

def unfinished(q, a, rng):                         # the first words of a command: wait for the rest
    w = q.split(); return " ".join(w[:max(1, int(len(w) * rng.uniform(0.15, 0.4)))]) if len(w) >= 5 and "\n" not in a and a.split()[0] in ("click", "double", "right", "type", "show", "set", "drag", "cell") else None
def extra(rng):                                    # commands that need no place on the picture
    r = rng.random()
    if r < 0.62: return other_command(rng, TEXTS)
    if r < 0.76: return speak(rng.choice(TELL), rng), "tell"
    if r < 0.88: return write_command(rng)
    while True:
        q, a = other_tool(rng, [], "")
        if a.startswith(("key", "window")): return q, a
def picture_sample(n, rng):
    few = False; path = None; r = rng.random(); i = None
    if mac and r < 0.12:
        ls = mac[rng.choice(mac_order)]; img = Image.open(ls[0][0]); els = [("click", speak(c if rng.random() < 0.75 or not v else "click the " + v, rng), b) for _, b, c, v in rng.sample(ls, min(CLICKS, len(ls)))]
    elif real and r < 0.12 + 0.88 * G.get("REAL_SHARE", 0.5):
        d = real[n % len(real)]; img = real_picture(d["pic"]); els = []; few = True
        for c in rng.sample(d["clicks"], min(CLICKS, len(d["clicks"]))): verb, q = real_click(c, rng); els.append((verb, q, real_box(c, *img.size)))
    else:
        i = order[n % len(order)]; rs = screens[i]; path = get_image(rs[0]); img = Image.open(path); els = []
        for r in rng.sample(rs, min(CLICKS * 2, len(rs))):
            name = spoken_name(r, names_on[i]); c = ("show", speak(rng.choice(SHOW).format(n=name), rng)) if name and rng.random() < 0.12 else click_command(r, names_on[i], rng)
            if c: els.append((*c, r["bbox"]))
    img.load()
    if path and not SMOKE and shutil.disk_usage(WORK).free < 12e9: path.unlink(missing_ok=True)      # never fill the disk
    img, els, size = view(img, [(q, v, b) for v, q, b in els], rng); w, h = img.size; turns = []; at = lambda b: "{:03d} {:03d}".format(*xy(b, w, h)); els = [(q[:400], v, b) for q, v, b in els[:CLICKS] if 0 <= b[0] < b[2] <= w + 2 and 0 <= b[1] < b[3] <= h + 2]
    for q, v, b in els:
        a = f"{v} {at(b)}"; r = rng.random(); t = None
        if r < 0.10 and v == "click" and len(q) < 60: t = two_steps((q, a), extra(rng), rng)
        if r > 0.95 and (u := unfinished(q, a, rng)): turns.append((u, "wait", None)); continue
        if t and (t[1].split("\n")[1].startswith(("type", "key", "next"))): turns.append((*t, b)); continue
        turns.append((q, a, b))
    named = [(b, n) for q, v, b in els if i and (n := next((str(r["text"]).strip() for r in screens[i] if v == "click" and str(r.get("text") or "").strip() and str(r["text"]).strip().lower() in q.lower()), None))]
    if len(named) > 1 and rng.random() < 0.25: (b, n), (c, m) = rng.sample(named, 2); turns.append((speak(rng.choice(["drag {a} to {b}", "drag the {a} onto the {b}", "move {a} into {b}", "drop {a} on {b}"]).format(a=n, b=m), rng), f"drag {at(b)} {at(c)}", None))
    for _ in range(1 if few else 3): turns.append((*extra(rng), None))
    if voice and rng.random() < 0.5:                                    # a spoken command that fits any screen
        for _ in range(2):
            q, a, wh, heard = rng.choice(rng.choice(voice)["turns"])
            if wh and a.split()[0] in ("scroll", "type", "key", "window", "wait", "write", "tell"): turns.append((rough(sound(wh), rng), a, None))
    rng.shuffle(turns); turns = [t for t in turns if not isinstance(t[0], str) or allowed(t[0], t[1])]; return build(img, turns, (w, h), *size) if turns else None
def list_sample(n, rng):
    text, turns = omni_task(rng, pools[rng.choice(list_keys)], TEXTS, commands=12); out = []
    for q, a in turns:
        if not allowed(q, a): continue
        u = unfinished(q, a, rng) if rng.random() < 0.08 else None; out.append((u, "wait", None) if u else (q[:400], a, None))
    return build(text, out) if out else None
def voice_sample(n, rng):
    v = voice[n % len(voice)]; out = []
    for q, a, wh, heard in v["turns"]:
        if not wh: continue
        r = rng.random()
        if heard and r < 0.35: out.append((heard, a, None)); continue     # what a small speech model wrote down, mistakes included
        x = sound(wh); cut = len(q.split()) >= 5 and "\n" not in a and a.split()[0] in ("click", "type", "show", "set", "cell") and r > 0.92
        out.append((rough(x[:int(len(x) * rng.uniform(0.15, 0.35))] if cut else x, rng), "wait" if cut else a, None))
    return build(v["list"], out) if out else None
kept = []                                          # the original model's own answers to writing and questions about the screen, so it does not lose those skills
def keep_sample(n, rng):
    pic, q, a = kept[n % len(kept)]; o, seq = ({}, []) if pic is None else see(Image.open(pic)); o = {k: o[k] for k in ("pixel_values", "image_grid_thw") if k in o}; pre = ids(FREE if seq else COMPOSE) + seq + ids(("\n" if seq else "") + q + ANSWER); out = ids(a) + END
    return {"input_ids": torch.tensor([pre + out]), "labels": torch.tensor([[-100] * len(pre) + out]), "center": torch.full((1, len(pre) + len(out)), -1), "sigma": torch.zeros(1, len(pre) + len(out)), **o}
KIND = {"picture": picture_sample, "list": list_sample, "voice": voice_sample, "keep": keep_sample}
def sample(n):
    rng = random.Random(SEED * 1_000_003 + n); use = {k: s for k, s in SHARE.items() if s and (k != "voice" or voice) and (k != "keep" or kept)}; k = rng.choices(list(use), list(use.values()))[0]; x = KIND[k](n, rng)
    if x is not None: x["kind"] = k
    return x
mac_order = sorted(mac)

auto = lambda: torch.autocast(DEVICE, dtype=getattr(torch, HALF), enabled=DEVICE == "cuda")
PER_SCREEN = G.get("PER_SCREEN", 90)                 # about the number of answer tokens per screen, so every answer counts the same
def loss_on(b):
    kind = b.pop("kind"); b = {k: v.to(DEVICE, non_blocking=True) for k, v in b.items()}; lab, c, g = b.pop("labels")[0, 1:], b.pop("center")[0, 1:], b.pop("sigma")[0, 1:]; m = lab != -100
    with auto(): logits = model.lm_head(model.model(**b, use_cache=False).last_hidden_state[0, :-1][m])
    lp = torch.log_softmax(logits.float(), -1); lab, c, g = lab[m], c[m], g[m]; nll = -lp.gather(1, lab[:, None])[:, 0]; n = c >= 0
    if n.any(): grid = torch.arange(1000, device=lp.device)[None].float(); w = torch.softmax(-((grid - c[n][:, None].float()) ** 2) / (2 * g[n][:, None].float() ** 2), -1); nll = nll.clone(); nll[n] = -(w * lp[n][:, NUM.to(lp.device)]).sum(-1)
    return nll.sum() / (PER_SCREEN if kind != "keep" else max(PER_SCREEN, len(nll) * 2)), nll.mean().item()

# ---------- scoring ----------
def write(o, seq, n):
    seq = torch.tensor([seq]).to(DEVICE)
    with torch.inference_mode(), auto(): out = model.generate(input_ids=seq, attention_mask=torch.ones_like(seq), **{k: v.to(DEVICE) for k, v in o.items()}, max_new_tokens=4 if SMOKE else n, do_sample=False, generation_mode="text")
    out = out.sequences if hasattr(out, "sequences") else out; return tok.decode(out[0, seq.shape[1]:], skip_special_tokens=True).strip()
def act(img, q, most=None, grow=1.0):
    o, seq = start(img, most, grow)
    if isinstance(q, str): seq = seq + ids(" " + safe_text(q) + ANSWER)
    else: s, t = hear(q); o = {**o, "input_features": s["input_features"], "feature_attention_mask": s["feature_attention_mask"]}; seq = seq + t + ids(ANSWER)
    return write(o, seq, 60)
def free(q, pic=None):
    o, s = see(Image.open(pic)) if pic else ({}, []); return write({k: o[k] for k in ("pixel_values", "image_grid_thw") if k in o}, ids(FREE if s else COMPOSE) + s + ids(("\n" if s else "") + q + ANSWER), 220)
def point(a): m = re.match(r"(?:click|double|right|show) (\d{3}) (\d{3})", a); return ((int(m[1]) + 0.5) / 1000, (int(m[2]) + 0.5) / 1000) if m else None
def hit(path, text, box):                          # (right at the first look, right after the close-up)
    with Image.open(path) as im:
        im = im.convert("RGB"); w, h = im.size; inside = lambda p: int(bool(p and box[0] <= p[0] * w <= box[2] and box[1] <= p[1] * h <= box[3])); p = point(act(im, text))
        if not p: return 0, 0
        cw, ch = int(0.3 * w), int(0.3 * h); x, y = int(min(max(0, p[0] * w - cw / 2), w - cw)), int(min(max(0, p[1] * h - ch / 2), h - ch)); q = point(act(im.crop((x, y, x + cw, y + ch)), text, CLOSE_TOKENS, CLOSE_GROW))
    return inside(p), inside(((x + q[0] * cw) / w, (y + q[1] * ch) / h) if q else p)
def screenspot():
    import zipfile
    b = f"{HF}/datasets/OS-Copilot/ScreenSpot-v2/resolve/main"; data = json.loads(fetch(f"{b}/screenspot_desktop_v2.json", WORK / "ss.json").read_text()); z = zipfile.ZipFile(fetch(f"{b}/screenspotv2_image.zip", WORK / "ss.zip")); names = {Path(n).name: n for n in z.namelist() if not n.startswith("__MACOSX")}; out = []
    for d in data:
        p = WORK / "ss" / d["img_filename"]
        if not p.exists(): p.parent.mkdir(exist_ok=True); p.write_bytes(z.read(names[d["img_filename"]]))
        x, y, w, h = d["bbox"]; out.append((p, d["instruction"], (x, y, x + w, y + h)))
    return out
in_turn(lambda: list(ThreadPoolExecutor(8).map(get_image, held_rows)))
TESTS = {"GroundCUA held-out": [(image_path(r), r["instruction"], r["bbox"]) for r in held_rows], "Named clicks": [(image_path(r), random.Random(r["id"]).choice(TEST_CLICK).format(n=n), r["bbox"]) for r in held_rows if (n := spoken_name(r, names_on[r["id"]]))]}
if not SMOKE: TESTS["ScreenSpot-v2 desktop"] = in_turn(screenspot)
if mac_test: TESTS["Mac clicks"] = [(p, c, b) for p, b, c, _ in mac_test][:150]
if real_test: TESTS["Clicks by people on Mac"] = [(WORK / "real_test" / f"{k}.png", "click " + d["clicks"][0][3], real_box(d["clicks"][0], *d["pic"][3:5], k=1.8)) for k, d in enumerate(real_test) if d["clicks"][0][0] == "click"]
def score(part=1):                                 # the GPUs share the work
    model.eval(); t = time.time(); jobs = [("click", name, k) for name, items in TESTS.items() for k in range(0, len(items), part)]; T = range(0, len(TESTS_TEXT), 40 if SMOKE else part)
    jobs += [("typed", "", k) for k in T] + [("spoken", "", k) for k in T if TESTS_TEXT[k][4]]; got = {}
    for job in jobs[RANK::WORLD]:
        kind, name, k = job; got[job] = hit(*TESTS[name][k]) if kind == "click" else act(TESTS_TEXT[k][1], TESTS_TEXT[k][2] if kind == "typed" else sound(TESTS_TEXT[k][4]))
    got = merge(got); res, miss = {"hits": {}}, []
    for name, items in TESTS.items(): hs, zs = zip(*[got["click", name, k] for k in range(0, len(items), part)]); res[name + " + close-up"] = f"{sum(zs)}/{len(zs)} = {100*sum(zs)/len(zs):.1f}%"; res[name] = f"{sum(hs)}/{len(hs)} = {100*sum(hs)/len(hs):.1f}%"; res["hits"][name] = hs
    for way in ("typed", "spoken"):
        by = collections.defaultdict(list)
        for k in T:
            if (way, "", k) not in got: continue
            kind, _, q, w = TESTS_TEXT[k][:4]; ok = right(got[way, "", k], w); by[kind].append(ok)
            if not ok: miss.append((way, kind, q, w, got[way, "", k]))
        if by: res[way] = f"{sum(map(sum, by.values()))}/{sum(map(len, by.values()))}"; res[way + " by kind"] = {k: f"{sum(v)}/{len(v)}" for k, v in by.items()}
    random.Random(1).shuffle(miss); res["misses"] = miss[:80]; res["minutes"] = round((time.time() - t) / 60, 1); model.train(); return res
show = lambda r: {k: v for k, v in r.items() if k not in ("hits", "misses")}

# ---------- the original model's answers that it should keep ----------
def collect(minutes):
    rng = random.Random(50 + RANK); t = time.time(); model.eval(); Lora.on = False; out = {}
    while time.time() - t < minutes * 60 and len(out) < (2 if SMOKE else 400):
        pic = get_image(screens[rng.choice(order)][0]) if rng.random() < 0.5 else None; q = rng.choice(TELL) if pic else write_command(rng)[0]; a = free(q, pic)
        if 2 < len(a) and len(ids(a)) < 210 or SMOKE: out[RANK, len(out)] = (str(pic) if pic else None, q, a or "ok")
    Lora.on = True; model.train(); return list(merge(out).values())
if SHARE["keep"]: kept = collect(G.get("KEEP_MINUTES", 8)); say(len(kept), "answers of the original model to keep, like", kept[:2])

# ---------- train ----------
groups = [([p for n, m in lora.items() if ("language_model" in n) == lm for p in (m.a, m.b)], lr) for lm, lr in ((True, LR), (False, LR_VISION))]; params = [p for g, _ in groups for p in g]
opt = torch.optim.AdamW([{"params": g, "lr": lr, "k": lr} for g, lr in groups if g], betas=(0.9, 0.98), weight_decay=0.01); scaler = torch.amp.GradScaler(DEVICE, init_scale=1024, enabled=DEVICE == "cuda" and HALF == "float16")          # bfloat16 needs no scaling
def save():                                        # only the trained part, small enough to keep often
    if not MAIN: return
    from safetensors.torch import save_file
    save_file({f"{n}.{k}": getattr(m, k).detach().cpu().contiguous() for n, m in lora.items() for k in ("a", "b")}, OUT / "lora.tmp", metadata={"alpha_over_r": str(next(iter(lora.values())).k)}); os.replace(OUT / "lora.tmp", OUT / "swooplet_lora.safetensors")
    torch.save({"opt": opt.state_dict(), "step": step, "next": nxt[0], "seconds": time.time() - t0}, OUT / "resume.tmp"); os.replace(OUT / "resume.tmp", OUT / "resume.pt")          # to go on after a disconnect
pool, ready, nxt, stats, kinds = ThreadPoolExecutor(G.get("WORKERS", 3)), collections.deque(), [G.get("START_AT", 0) + RANK], collections.Counter(), collections.Counter()
def safe(n):
    try: return sample(n)
    except Exception as e: return repr(e)[:200]
def batch():
    while True:
        while len(ready) < 12: ready.append(pool.submit(safe, nxt[0])); nxt[0] += WORLD
        x = ready.popleft().result()
        if isinstance(x, dict) and x["input_ids"].shape[1] < G.get("LONGEST", 2600): kinds[x["kind"]] += 1; return x
        stats["too long" if isinstance(x, dict) else "skipped"] += 1
        if isinstance(x, str) and stats["shown"] < 5: stats["shown"] += 1; print("skipped one:", x, flush=True)
        assert stats["skipped"] < 60 + nxt[0] // 10, "too many skipped"
def clock():                                       # both processes follow the first one's clock, so they stop and save together
    v = torch.tensor([time.time() - t0, time.time() - last_save], device=DEVICE, dtype=torch.float32)
    if WORLD > 1: dist.broadcast(v, 0)
    return v.tolist()
if G.get("SCORE_FIRST"): say("BEFORE TRAINING", show(score(G["SCORE_FIRST"])))
model.train(); step, run, t0, last_save, wait = 0, [], time.time(), time.time(), 0.0; budget, every, saves = TRAIN_MINUTES * 60, G.get("SAVE_MINUTES", 30) * 60, 0
if AGAIN: old = torch.load(OUT / "resume.pt", map_location="cpu"); opt.load_state_dict(old["opt"]); step, nxt[0] = old["step"], old["next"] + RANK; t0 -= old["seconds"]; say("resumed at step", step, "after", round(old["seconds"] / 60), "minutes")
first, began = step, time.time()
while not (SMOKE and step >= first + 3):
    now, since = clock()
    if now >= budget: break
    if since > every:                              # save often (quick), score now and then (takes minutes)
        save(); saves += 1; say("saved")
        if saves % G.get("SCORE_EVERY", 4) == 0: r5 = score(6); say("SCORES SO FAR", show(r5), "|", r5["misses"][:5])
        last_save = time.time()
    for g in opt.param_groups: g["lr"] = g["k"] * min(1, (step + 1) / 40) * (0.04 + 0.96 * 0.5 * (1 + math.cos(math.pi * now / budget)))
    for _ in range(ACCUM):
        a = time.time(); b = batch(); wait += time.time() - a
        try:
            loss, mean = loss_on(b)
            if not torch.isfinite(loss): stats["bad loss"] += 1; assert stats["bad loss"] < 40, "the model breaks in half precision"; continue
            scaler.scale(loss / ACCUM).backward(); run.append(mean)
        except torch.OutOfMemoryError: stats["too big"] += 1; loss = None; assert stats["too big"] < 20 + step // 20, "out of graphics memory too often"
        if loss is None: del b; gc.collect(); torch.cuda.empty_cache()
    for p in params: p.grad = torch.zeros_like(p) if p.grad is None else p.grad
    if WORLD > 1: [w.wait() for w in [dist.all_reduce(p.grad.div_(WORLD), async_op=True) for p in params]]
    scaler.unscale_(opt); torch.nn.utils.clip_grad_norm_(params, 1.0); scaler.step(opt); scaler.update(); opt.zero_grad(set_to_none=True); step += 1
    if step % (10 if step < 60 else 50) == 0 or SMOKE:
        el, n = time.time() - began, (step - first) * ACCUM * WORLD; say(f"step {step} | {n} screens | loss {sum(run)/max(1,len(run)):.3f} | {(time.time() - t0)/60:.1f} min | {el/n:.2f}s per screen, {100*wait/el:.0f}% waiting for data | {torch.cuda.max_memory_allocated()/1e9 if DEVICE == 'cuda' else 0:.1f} GB | scale {scaler.get_scale():.0f} | {dict(kinds)} {dict(stats)}"); run = []
pool.shutdown(wait=False, cancel_futures=True); bad = sum(int((~torch.isfinite(p)).sum()) for p in params); say("TRAINED", step, "steps |", step * ACCUM * WORLD, "screens | bad weights", bad); assert bad == 0
save(); res = score(G.get("SCORE_PART", 1)); model.eval(); ASKS = ["make me a grocery list of milk, eggs, bread and two kilos of chicken", "write an email to my boss saying I'm sick today and can't come in", "write a to do list for moving to a new apartment"]
if MAIN: res["writing"] = {q: free(q) for q in ASKS}; res["questions"] = {q: free(q, TESTS["GroundCUA held-out"][k][0]) for k, q in enumerate(TELL_TEST[:2])}
if WORLD > 1: dist.barrier(); dist.destroy_process_group()
if not MAIN: sys.exit(0)
res.update(steps=step, screens=step * ACCUM * WORLD, minutes_trained=TRAIN_MINUTES, max_tokens=MAX_TOKENS, next_at=nxt[0], settings=G); (OUT / "scores_omni.json").write_text(json.dumps(res, indent=1)); print("SCORES", json.dumps(show(res), indent=1)); [print("MISS", m) for m in res["misses"][:25]]; sys.stdout.flush()

# ---------- one file again, and the small files for laptops (omni_export.py) ----------
del model, opt; lora.clear(); gc.collect(); shutil.rmtree(WORK / "images", ignore_errors=True)
if DEVICE == "cuda": torch.cuda.empty_cache()
p = subprocess.run([sys.executable, str(Path(__file__).parent / "omni_export.py"), str(OUT / "swooplet_lora.safetensors"), str(OUT), *(["--no-gguf"] if SMOKE else []), *(["--full"] if G.get("KEEP_FULL", True) else [])], env={**os.environ, "WORK": str(WORK)})
print("ALL DONE" if p.returncode == 0 else "TRAINED, BUT THE EXPORT FAILED: run omni_export.py on swooplet_lora.safetensors", flush=True)
