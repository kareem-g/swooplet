# The all-in-one Swooplet: LFM3-Omni-2B (LiquidAI) taught to control a computer. Runs on Kaggle with both GPUs (see build_omni.py):
#   SWOOPLET='{"TRAIN_MINUTES": 180}' torchrun --nproc_per_node 2 omni_train.py
# One A100: add "BF16": true, "ACCUM": 16, "SAVE_MEMORY": false, "OUT": "folder that survives", "INPUT": "folder with the data" (see swooplet_A100.ipynb).
# A bigger model on one RTX 5090 or RTX PRO 6000: "BASE", "REV", "TARGET" (see NEXT_ROUND.md). The kinds of examples and their shares: SHARE.
# "RESUME": true goes on after a disconnect, from the newest save in OUT.
# It learns from: screenshots (GroundCUA, AgentNet, Screen2AX), numbered lists of what is on the screen, and spoken commands (voice_make.py).
# Only small add-on weights (LoRA) are trained; at the end they are added into the original file, so every name in it stays the same.
import os, sys, json, math, random, re, time, hashlib, subprocess, shutil, io, gc, threading, collections, glob
from pathlib import Path
from concurrent.futures import ThreadPoolExecutor
SMOKE = os.environ.get("SWOOPLET_SMOKE")          # local code test only: tiny random model
G = json.loads(os.environ.get("SWOOPLET", "{}")); RANK, WORLD = int(os.environ.get("RANK", 0)), int(os.environ.get("WORLD_SIZE", 1)); MAIN = RANK == 0
os.environ.update(TOKENIZERS_PARALLELISM="false", USE_HUB_KERNELS="NO", HF_HUB_DISABLE_PROGRESS_BARS="1", PYTORCH_CUDA_ALLOC_CONF="expandable_segments:True", PYTORCH_ALLOC_CONF="expandable_segments:True")
HF, DATASET = "https://huggingface.co", "ServiceNow/GroundCUA"; OMNI = "LiquidAI/LFM3-Omni-2B"; BASE, REV = G.get("BASE", OMNI), G.get("REV", "8a1db8d1217a2d50931d2b2e65038c9b362e2a83" if G.get("BASE", OMNI) == OMNI else None)
TRAIN_MINUTES, MAX_TOKENS, ACCUM = G.get("TRAIN_MINUTES", 30), 80 if SMOKE else G.get("MAX_TOKENS", 600), G.get("ACCUM", 8)        # picture size: 600 blocks of 32x32 = about 0.6 megapixels
LR, LR_VISION, R, SEED = G.get("LR", 2e-4), G.get("LR_VISION", 1e-4), G.get("R", 32), 7; CLICKS = G.get("CLICKS", 12)
SHARE = {"picture": 0.62, "list": 0.18, "voice": 0.15, "keep": 0.05, "steps": 0, "long": 0, "lang": 0, "windows": 0, **G.get("SHARE", {})}          # the last four: next round (next_data.py, agentnet_steps.py)
LOOKS = G.get("LOOKS", [])                         # other ways to look, only for the final score: [blocks of the first look, part of the screen in the close-up, blocks of the close-up, with the app's grid or not]
WORK = Path(SMOKE) if SMOKE else Path("/tmp/swooplet"); OUT = WORK / "out" if SMOKE else Path(G.get("OUT", "/kaggle/working/out")); HALF = "bfloat16" if G.get("BF16") else "float16"
for d in (WORK, OUT): d.mkdir(parents=True, exist_ok=True)
sys.path.insert(0, str(Path(__file__).parent))
import numpy as np, requests, torch, torch.distributed as dist
from PIL import Image
from lfm_data import clean_name, list_tests, click_command, real_click, other_command, test_commands, spoken_name, speak, TEST_CLICK, WORDS
from omni_data import omni_task, omni_tests, write_command, two_steps, right, SHOW, TELL, TELL_TEST, WRITE_TEST, WRITER
from tool_data import other_tool
from lang_data import LANGS
import next_data as nx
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
held_ids = {r["id"] for r in held_rows}; held_screens = collections.defaultdict(list)
for r in rows:
    if r["id"] in held_ids: held_screens[r["id"]].append(r)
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
real, real_test, win_test, steps, steps_test = [], [], [], [], []                           # clicks that people really made on Mac and Windows (AgentNet, MIT), prepared by agentnet_prep.py
def find(name): return [Path(x) for x in glob.glob(f"{G.get('INPUT', '/kaggle/input')}/**/{name}", recursive=True)]
def real_picture(p, where=None):
    with open((where or real_dir) / p[0], "rb") as f: f.seek(p[1]); return Image.open(io.BytesIO(f.read(p[2])))
def real_box(c, w, h, k=1.0): return (max(0, (c[1] - .012 * k) * w), max(0, (c[2] - .012 * k) * h), min(w, (c[1] + .012 * k) * w), min(h, (c[2] + .012 * k) * h))
if f := find("agentnet.jsonl"):
    real_dir = f[0].parent
    for l in open(f[0]):
        d = json.loads(l)
        if int(hashlib.sha256(d["task"].encode()).hexdigest(), 16) % 40: real.append(d)
        else: (real_test if d["os"] == "mac" else win_test).append(d)
    for v in (real, real_test, win_test): v.sort(key=lambda d: d["pic"]); random.Random(SEED).shuffle(v)
    real_test, win_test = real_test[:200], win_test[:200]; real_by = {o: [d for d in real if d["os"] == o] for o in ("mac", "windows")}
    def write_tests():
        (WORK / "real_test").mkdir(exist_ok=True)
        for o, v in (("", real_test), ("win_", win_test)): [real_picture(d["pic"]).save(WORK / "real_test" / f"{o}{k}.png") for k, d in enumerate(v)]
    in_turn(write_tests); say(len(real), "pictures with clicks by people,", sum(len(d["clicks"]) for d in real), "clicks |", len(real_test), "Mac and", len(win_test), "Windows held out")
else: assert SMOKE or not G.get("NEED_REAL", 1), "the prepared AgentNet data is not attached to this notebook"
if f := find("steps.jsonl"):                       # real tasks step by step (agentnet_steps.py), the same held-out tasks as above
    steps_dir = f[0].parent
    for l in open(f[0]): d = json.loads(l); (steps if int(hashlib.sha256(d["task"].encode()).hexdigest(), 16) % 40 else steps_test).append(d)
    for v in (steps, steps_test): v.sort(key=lambda d: d["pic"]); random.Random(SEED).shuffle(v)
    steps_drag = [d for d in steps if d["now"][0][0] == "drag"]; steps_test = [d for d in steps_test if d["now"][0][0] == "drag"][:60] + [d for d in steps_test if d["now"][0][0] != "drag"][:140]
    say(len(steps), "steps of real tasks,", len(steps_drag), "of them drags,", dict(collections.Counter(d["os"] for d in steps)), "|", len(steps_test), "held out")
else: assert SMOKE or not SHARE["steps"], "the real long tasks (steps.jsonl) are not attached to this notebook"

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
NEXT = any(SHARE[k] for k in ("steps", "long", "lang", "windows")); next_pools = {k: pools[k] for k in list_keys}
NEXT_TEXT, CHAINS = (nx.next_tests(next_pools), nx.chain_tests(next_pools)) if NEXT else ([], [])
if MAIN and NEXT: (OUT / "next_tests.json").write_text(json.dumps({"tests": [[*t, None, None] for t in NEXT_TEXT], "chains": CHAINS}, ensure_ascii=False))          # the same tests for the small files on a laptop: swooplet_test.py --next
held_text = {l[5:] for t in [*TESTS_TEXT, *NEXT_TEXT] for l in t[3].split("\n") if l.startswith("type ")}; held_said = {t[2].strip().lower() for t in [*TESTS_TEXT, *NEXT_TEXT]} | {c["said"].strip().lower() for _, c in CHAINS}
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
    model, info = AutoModelForMultimodalLM.from_pretrained(base, dtype=getattr(torch, HALF), trust_remote_code=True, **({"use_kernels": False} if BASE == OMNI else {}), output_loading_info=True)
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
TARGET = re.compile(G["TARGET"]) if G.get("TARGET") else re.compile(r"model\.(language_model|vision_tower)\..*\.(q_proj|k_proj|v_proj|o_proj|in_proj|out_proj|w1|w2|w3)$|model\.multi_modal_projector\.linear_[12]$"); lora = {}
for n, m in list(model.named_modules()):
    if TARGET.match(n) and isinstance(m, torch.nn.Linear): lora[n] = Lora(m, R, G.get("ALPHA", 32) / R); setattr(model.get_submodule(n.rsplit(".", 1)[0]), n.rsplit(".", 1)[1], lora[n])
assert len(lora) > 10, "nothing to train"
if WORLD > 1: [dist.broadcast(p.data, 0) for m in lora.values() for p in (m.a, m.b)]
AGAIN = bool(G.get("RESUME")) and (OUT / "resume.pt").exists()
if AGAIN or G.get("START_FROM"):
    from safetensors.torch import load_file
    found = [OUT / "swooplet_lora.safetensors"] if AGAIN else [in_turn(lambda: fetch(G["START_FROM"], WORK / "start.safetensors"))] if G["START_FROM"].startswith("https://") else find(G["START_FROM"]); assert found, "START_FROM was not found in INPUT"
    sd = load_file(found[0]); [(m.a.data.copy_(sd[n + ".a"]), m.b.data.copy_(sd[n + ".b"])) for n, m in lora.items()]; say("going on from", found[0])
if G.get("SAVE_MEMORY", True): model.gradient_checkpointing_enable(gradient_checkpointing_kwargs={"use_reentrant": False})
say(len(lora), "layers get a trained part,", round(sum(m.a.numel() + m.b.numel() for m in lora.values()) / 1e6, 1), "million numbers")
ids = lambda s: tok(s, add_special_tokens=False)["input_ids"]
NUM = torch.tensor([ids(f" {n:03d}")[-1] for n in range(1000)]); NUM_OF = {t: n for n, t in enumerate(NUM.tolist())}; WHOLE = len(NUM_OF) == 1000 and len(ids(" 087")) == 2        # 087 is one token: a near miss can count as nearly right
assert WHOLE or BASE != OMNI, "numbers are not single tokens"

def fit(w, h, most=None, grow=1.0):                # same size the app will send: multiples of 32, at most MAX_TOKENS blocks
    most = most or MAX_TOKENS; s = min(grow, math.sqrt(most * 1024 / (w * h))); W, H = max(2, round(w * s / 32)), max(2, round(h * s / 32))
    while W * H > most: W, H = (W - 1, H) if W / H > w / h else (W, H - 1)
    while W * H < 64: W, H = W + 1, H + 1           # the model's own smallest picture
    return W * 32, H * 32
SYSTEM = "You control the computer. Answer only with actions."
BOS = tok.bos_token or ""; HEAD = f"{BOS}<|im_start|>system\n{SYSTEM}<|im_end|>\n<|im_start|>user\n"; FREE = f"{BOS}<|im_start|>user\n"; COMPOSE = f"{BOS}<|im_start|>system\n{WRITER}<|im_end|>\n<|im_start|>user\n"; SAID = "The person said:"
ANSWER = "<|im_end|>\n<|im_start|>assistant\n<think></think>"; AND_THEN = "\n<|im_start|>user\n" + SAID; END = ids("<|im_end|>")
want = processor.apply_chat_template([{"role": "system", "content": SYSTEM}, {"role": "user", "content": "On screen:\nX\n\nThe person said: hello"}], add_generation_prompt=True, tokenize=False)
assert BASE != OMNI or want == HEAD + "On screen:\nX\n\n" + SAID + " hello" + ANSWER, (want, "the chat format is different from what is trained")
def safe_text(s): return s.replace("<", "(").replace("|", "/")
VS, VE, IMG, AUD = ids("<|vision_start|>"), ids("<|vision_end|>"), model.config.image_token_id, getattr(model.config, "audio_token_id", None)
def see(img, most=None, grow=1.0, grid=False):
    img = img.convert("RGB"); img = img.resize(fit(*img.size, most, grow), Image.LANCZOS); img = nx.with_grid(img) if grid else img; o = processor.image_processor(images=[img], return_tensors="pt"); g = o["image_grid_thw"][0].tolist()
    assert g == [1, img.height // 16, img.width // 16], (g, img.size); return o, VS + [IMG] * (g[1] * g[2] // 4) + VE
def hear(x):
    o = processor.feature_extractor(x, sampling_rate=16000, return_tensors="pt"); n = processor.feature_extractor.num_encoder_tokens(int(o["feature_attention_mask"].sum())); return o, VS + [AUD] * int(n) + VE
def xy(box, w, h): return min(999, max(0, int(1000 * (box[0] + box[2]) / 2 / w))), min(999, max(0, int(1000 * (box[1] + box[3]) / 2 / h)))
def start(img, most=None, grow=1.0, grid=False):               # everything before the person speaks: a picture or a list of what is on the screen
    if isinstance(img, str): return {}, ids(HEAD + "On screen:\n" + img.replace("<", "(") + "\n\n" + SAID)
    o, seq = see(img, most, grow, grid); return {"pixel_values": o["pixel_values"], "image_grid_thw": o["image_grid_thw"]}, ids(HEAD) + seq + ids("\n" + SAID)
def build(img, turns, size=None, most=None, grow=1.0, grid=False):     # turns: (command as text or sound, answer, box or None, or a list of boxes for a drag)
    o, seq = start(img, most, grow, grid); lab, soft, snd = [-100] * len(seq), [(-1, 0.0)] * len(seq), []
    for k, (q, a, box) in enumerate(turns):
        if isinstance(q, str): pre = ids(" " + safe_text(q) + ANSWER)
        else: s, t = hear(q); snd.append(s); pre = t + ids(ANSWER)
        pre = (ids(AND_THEN) if k else []) + pre; out = ids(a) + END; s = [(-1, 0.0)] * len(out); seq += pre + out; lab += [-100] * len(pre) + out
        if box and WHOLE:                          # a near miss is nearly right: spread the target over the element
            bs = box if isinstance(box[0], (list, tuple)) else [box]
            for j, c, span in zip([j for j, t in enumerate(out) if t in NUM_OF][:2 * len(bs)], [c for b in bs for c in xy(b, *size)], [s for b in bs for s in ((b[2] - b[0]) / size[0], (b[3] - b[1]) / size[1])]): assert NUM_OF[out[j]] == c; s[j] = (c, min(12.0, max(1.5, span * 1000 / 6)))
        soft += [(-1, 0.0)] * len(pre) + s
    if snd:
        L = max(s["input_features"].shape[-1] for s in snd); p = lambda v, e: torch.nn.functional.pad(v, (0, L - v.shape[-1]), value=e)
        o["input_features"] = torch.cat([p(s["input_features"], 0.0) for s in snd]); o["feature_attention_mask"] = torch.cat([p(s["feature_attention_mask"], 0) for s in snd])
    return {"input_ids": torch.tensor([seq]), "labels": torch.tensor([lab]), "center": torch.tensor([[c for c, _ in soft]]), "sigma": torch.tensor([[g for _, g in soft]]), **o}

CLOSE, CLOSE_TOKENS, CLOSE_GROW, SMALL_LOOK = G.get("CLOSE", 0.4), 200, 1.6, G.get("SMALL_LOOK", 0.5); SMALLEST, PARTS = 64 if SMOKE else G.get("SMALLEST", MAX_TOKENS * 2 // 5), G.get("PARTS", [0.2, 0.45])       # the app looks twice: the whole screen, then a close-up around the first answer
def view(img, els, rng):
    r, (w, h) = rng.random(), img.size
    if r < CLOSE and els:
        f = rng.uniform(*PARTS); cw, ch = int(f * w), int(f * h); b = rng.choice(els)[2]
        x, y = (int(min(max(0, (b[k] + b[k + 2]) / 2 - c * rng.uniform(0.12, 0.88)), full - c)) for k, c, full in ((0, cw, w), (1, ch, h))); part = (x, y, x + cw, y + ch); least = 1; size = (rng.randint(110, 300), rng.uniform(1.0, CLOSE_GROW))
    elif r < CLOSE + 0.12:
        f, g = rng.uniform(0.5, 1), rng.uniform(0.5, 1); x, y = int(rng.random() * (1 - f) * w), int(rng.random() * (1 - g) * h); part = (x, y, x + int(f * w), y + int(g * h)); least = min(3, len(els)); size = (None, 1.0)
    else: return img, els, (rng.randint(SMALLEST, MAX_TOKENS) if rng.random() < SMALL_LOOK else None, 1.0)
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
GRID = G.get("GRID", 0)                              # share of the pictures with the lines that the app draws on them since version 0.2.3
HARD = G.get("HARD", 0)                              # at most this many hard-to-find clicks on every GroundCUA picture
def lang_click(name, rng, code=None, test=False):  # a click on a picture, asked for in another language
    code = code or rng.choices(list(LANGS), [L["share"] for L in LANGS.values()])[0]; L = LANGS[code]; t = rng.choice((L["test"] if test else L)["click"]); n = L["names"].get(name, name) if rng.random() < 0.7 else name
    return "click", t.format(n=n) if test else nx.lang_speak(rng, L, t.format(n=n))
def drag_words(a, b, rng):
    if rng.random() < G.get("LANG_CLICKS", 0): L = LANGS[rng.choices(list(LANGS), [L["share"] for L in LANGS.values()])[0]]; return nx.lang_speak(rng, L, rng.choice(L["drag"]).format(a=a, b=b))
    return speak(rng.choice(nx.DRAG).format(a=a, b=b), rng, keep_case=True)
def picture_sample(n, rng):
    few = False; path = None; r = rng.random(); i = None
    if mac and r < 0.12:
        ls = mac[rng.choice(mac_order)]; img = Image.open(ls[0][0]); els = [("click", speak(c if rng.random() < 0.75 or not v else "click the " + v, rng), b) for _, b, c, v in rng.sample(ls, min(CLICKS, len(ls)))]
    elif real and r < 0.12 + 0.88 * G.get("REAL_SHARE", 0.5):
        v = real_by["windows" if rng.random() < G["WINDOWS_SHARE"] else "mac"] or real if "WINDOWS_SHARE" in G else real; d = v[n % len(v)]; img = real_picture(d["pic"]); els = []; few = True
        for c in rng.sample(d["clicks"], min(CLICKS, len(d["clicks"]))): verb, q = real_click(c, rng); els.append((verb, q, real_box(c, *img.size)))
    else:
        i = order[n % len(order)]; rs = screens[i]; path = get_image(rs[0]); img = Image.open(path); els = []
        with Image.open(path) as im: full = im.size
        if HARD:                                   # the next round: names that are there twice, very small things, and other languages
            for q, b, _ in (lambda h: rng.sample(h, min(HARD, len(h))))(nx.hard_clicks(rs, full, rng)): els.append(("click", speak(q, rng), b))
            rs = sorted(rs, key=lambda r: rng.random() * (0.4 if nx.small(r["bbox"], full) else 1))          # small things come first more often
        for r in (rs if HARD else rng.sample(rs, len(rs)))[:CLICKS * 2]:
            name = spoken_name(r, names_on[i]); c = ("show", speak(rng.choice(SHOW).format(n=name), rng)) if name and rng.random() < 0.12 else click_command(r, names_on[i], rng)
            if name and rng.random() < G.get("LANG_CLICKS", 0): c = lang_click(name, rng)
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
    if len(named) > 1:
        for _ in range(G.get("DRAGS", 1)):
            if rng.random() < G.get("DRAG_SHARE", 0.25): (b, n), (c, m) = rng.sample(named, 2); turns.append((drag_words(n, m, rng), f"drag {at(b)} {at(c)}", [b, c]))
    if HARD and named and rng.random() < 0.15:                          # selecting words: from their left end to their right end
        b, n = rng.choice(named); e = min((b[2] - b[0]) * 0.06, 4); p, q = (b[0], b[1], b[0] + 2 * e, b[3]), (b[2] - 2 * e, b[1], b[2], b[3])
        if b[2] - b[0] > 2.5 * (b[3] - b[1]): turns.append((speak(rng.choice(nx.MARK).format(n=n), rng, keep_case=True), f"drag {at(p)} {at(q)}", [p, q]))
    for _ in range(1 if few else 3): turns.append((*extra(rng), None))
    if voice and SHARE["voice"] and rng.random() < 0.5:                                    # a spoken command that fits any screen
        for _ in range(2):
            q, a, wh, heard = rng.choice(rng.choice(voice)["turns"])
            if wh and a.split()[0] in ("scroll", "type", "key", "window", "wait", "write", "tell"): turns.append((rough(sound(wh), rng), a, None))
    rng.shuffle(turns); turns = [t for t in turns if not isinstance(t[0], str) or allowed(t[0], t[1])]; return build(img, turns, (w, h), *size, grid=rng.random() < GRID) if turns else None
def list_sample(n, rng):
    text, turns = omni_task(rng, pools[rng.choice(list_keys)], TEXTS, commands=12); out = []
    for q, a in turns:
        if not allowed(q, a): continue
        u = unfinished(q, a, rng) if rng.random() < 0.08 else None; out.append((u, "wait", None) if u else (q[:400], a, None))
    return build(text, out) if out else None
def text_only(make):                               # the kinds of the next round that come as a list of what is on the screen
    def one(n, rng): text, turns = make(rng, pools[rng.choice(list_keys)]); out = [(q[:600], a, None) for q, a in turns if allowed(q, a)]; return build(text, out) if out else None
    return one
def step_words(d, rng, later=None, joins=nx.JOIN): # (what the person says, what comes after the first look)
    q, rest = d["said"], d["later"][:later]; plain = rng.random() < 0.6; tidy = lambda s: s.replace('"', "") if plain else s; j = [rng.choice(joins) for _ in q + rest]
    tail = "".join((j[k] if k else "") + tidy(s) for k, s in enumerate(rest)); return "".join((j[-k] if k else "") + tidy(s) for k, s in enumerate(q)) + (j[0] + tail if rest else ""), tail
def step_answer(d, w, h):                          # the lines for now and where they point
    lines, boxes = [], []
    for a in d["now"]:
        if a[0] in ("type", "key", "scroll"): lines.append(" ".join(map(str, a))); continue
        b = [real_box((0, a[k], a[k + 1]), w, h) for k in range(1, len(a), 2)]; boxes += b; lines.append(" ".join([a[0]] + ["{:03d} {:03d}".format(*xy(x, w, h)) for x in b]))
    return "\n".join(lines), boxes
def steps_sample(n, rng):
    v = steps_drag if steps_drag and rng.random() < 0.25 else steps; d = v[n % len(v)]; img = real_picture(d["pic"], steps_dir); img.load(); w, h = img.size; lines, boxes = step_answer(d, w, h); turns = []
    for m in {len(d["later"]), rng.randint(0, len(d["later"]))}:       # the same moment in a long and in a shorter request
        q, tail = step_words(d, rng, m); turns.append((speak(q, rng, keep_case=True)[:700], lines + ("\nnext " + tail if tail else ""), boxes or None))
    turns = [t for t in turns if len(t[0]) < 700 and allowed(t[0], t[1])]; return build(img, turns, (w, h), rng.randint(SMALLEST, MAX_TOKENS) if rng.random() < SMALL_LOOK else None, grid=rng.random() < GRID) if turns else None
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
KIND = {"picture": picture_sample, "list": list_sample, "voice": voice_sample, "keep": keep_sample, "steps": steps_sample, "long": text_only(lambda rng, p: nx.chain_task(rng, p, TEXTS)), "lang": text_only(nx.lang_task), "windows": text_only(lambda rng, p: nx.windows_task(rng, p, TEXTS))}
def sample(n):
    rng = random.Random(SEED * 1_000_003 + n); use = {k: s for k, s in SHARE.items() if s and (k != "voice" or voice) and (k != "steps" or steps) and (k != "keep" or kept)}; k = rng.choices(list(use), list(use.values()))[0]; x = KIND[k](n, rng)
    if x is not None: x["kind"] = k
    return x
mac_order = sorted(mac)

auto = lambda: torch.autocast(DEVICE, dtype=getattr(torch, HALF), enabled=DEVICE == "cuda")
PER_SCREEN = G.get("PER_SCREEN", 90)                 # about the number of answer tokens per screen, so every answer counts the same
def marks(seq, o): return {"mm_token_type_ids": (seq == IMG).int()} if BASE != OMNI and "image_grid_thw" in o else {}          # Qwen3-VL models want to be told where the picture is
def loss_on(b):
    kind = b.pop("kind"); b = {k: v.to(DEVICE, non_blocking=True) for k, v in b.items()}; lab, c, g = b.pop("labels")[0, 1:], b.pop("center")[0, 1:], b.pop("sigma")[0, 1:]; m = lab != -100; b.update(marks(b["input_ids"], b))
    with auto(): logits = model.lm_head(model.model(**b, use_cache=False).last_hidden_state[0, :-1][m])
    lp = torch.log_softmax(logits.float(), -1); lab, c, g = lab[m], c[m], g[m]; nll = -lp.gather(1, lab[:, None])[:, 0]; n = c >= 0
    if n.any(): grid = torch.arange(1000, device=lp.device)[None].float(); w = torch.softmax(-((grid - c[n][:, None].float()) ** 2) / (2 * g[n][:, None].float() ** 2), -1); nll = nll.clone(); nll[n] = -(w * lp[n][:, NUM.to(lp.device)]).sum(-1)
    return nll.sum() / (PER_SCREEN if kind != "keep" else max(PER_SCREEN, len(nll) * 2)), nll.mean().item()

# ---------- scoring ----------
def write(o, seq, n):
    seq = torch.tensor([seq]).to(DEVICE); o = {**o, **marks(seq, o)}
    with torch.inference_mode(), auto(): out = model.generate(input_ids=seq, attention_mask=torch.ones_like(seq), **{k: v.to(DEVICE) for k, v in o.items()}, max_new_tokens=4 if SMOKE else n, do_sample=False, **({"generation_mode": "text"} if BASE == OMNI else {}))
    out = out.sequences if hasattr(out, "sequences") else out; return tok.decode(out[0, seq.shape[1]:], skip_special_tokens=True).strip()
def act(img, q, most=None, grow=1.0, grid=False):
    o, seq = start(img, most, grow, grid)
    if isinstance(q, str): seq = seq + ids(" " + safe_text(q) + ANSWER)
    else: s, t = hear(q); o = {**o, "input_features": s["input_features"], "feature_attention_mask": s["feature_attention_mask"]}; seq = seq + t + ids(ANSWER)
    return write(o, seq, 60 if len(q) < 60 or not isinstance(q, str) else 220)          # the app allows 220 too; a long task is passed on in full
def free(q, pic=None):
    o, s = see(Image.open(pic)) if pic else ({}, []); return write({k: o[k] for k in ("pixel_values", "image_grid_thw") if k in o}, ids(FREE if s else COMPOSE) + s + ids(("\n" if s else "") + q + ANSWER), 220)
def point(a): m = re.match(r"(?:click|double|right|show) (\d{3}) (\d{3})", a); return ((int(m[1]) + 0.5) / 1000, (int(m[2]) + 0.5) / 1000) if m else None
def hit(path, text, box, look=None, part=0.3, close=CLOSE_TOKENS, grid=False):       # (right at the first look, right after the close-up)
    with Image.open(path) as im:
        im = im.convert("RGB"); w, h = im.size; inside = lambda p: int(bool(p and box[0] <= p[0] * w <= box[2] and box[1] <= p[1] * h <= box[3])); p = point(act(im, text, look, 1.0, grid))
        if not p: return 0, 0
        cw, ch = int(part * w), int(part * h); x, y = int(min(max(0, p[0] * w - cw / 2), w - cw)), int(min(max(0, p[1] * h - ch / 2), h - ch)); q = point(act(im.crop((x, y, x + cw, y + ch)), text, close, CLOSE_GROW, grid))
    return inside(p), inside(((x + q[0] * cw) / w, (y + q[1] * ch) / h) if q else p)
def places(a): m = re.match(r"\w+((?: \d{3})+)", a.split("\n")[0]); v = [(int(x) + 0.5) / 1000 for x in m[1].split()] if m else []; return list(zip(v[::2], v[1::2]))
def pulled(path, text, want, boxes):               # (the first action is right, and everything after it too): drags and steps of real tasks
    with Image.open(path) as im: im = im.convert("RGB"); got = act(im, text); w, h = im.size
    p, g, t = places(got), got.split("\n"), want.split("\n"); first = len(p) == len(boxes) and g[0].split()[:1] == t[0].split()[:1] and all(b[0] <= x * w <= b[2] and b[1] <= y * h <= b[3] for (x, y), b in zip(p, boxes)) if boxes else right(g[0], t[0])
    return int(first), int(first and (g[1:] == t[1:] or right("\n".join(g[1:]) or "-", "\n".join(t[1:]) or "-")))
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
if win_test: TESTS["Clicks by people on Windows"] = [(WORK / "real_test" / f"win_{k}.png", "click " + d["clicks"][0][3], real_box(d["clicks"][0], *d["pic"][3:5], k=1.8)) for k, d in enumerate(win_test) if d["clicks"][0][0] == "click"]
PULLS = {}
if NEXT:                                           # the new kinds on pictures, all from held-out screens and tasks
    t_rng = random.Random(81); hard, drags, zh = collections.defaultdict(list), [], []
    for r in {r["id"]: r for r in held_rows}.values():
        els = held_screens[r["id"]]; p = image_path(r)
        with Image.open(p) as im: size = im.size
        for q, b, why in nx.hard_clicks(els, size, t_rng, True): hard[why].append((p, q, b))
        v = [(clean_name(e.get("text")), e["bbox"]) for e in els]; v = [(n, b) for n, b in v if n and names_on[r["id"]][n.lower()] == 1]
        if len(v) > 1: (a, b), (c, d) = t_rng.sample(v, 2); w, h = size; drags.append((p, t_rng.choice(nx.DRAG_TEST).format(a=a, b=c), "drag {:03d} {:03d} {:03d} {:03d}".format(*xy(b, w, h), *xy(d, w, h)), [b, d]))
        if v: n, b = t_rng.choice(v); zh.append((p, lang_click(n, t_rng, "zh", True)[1], b))
        if tiny := [(n, b) for n, b in v if nx.small(b, size)]: n, b = t_rng.choice(tiny); hard["very small"].append((p, t_rng.choice(TEST_CLICK).format(n=n), b))
    TESTS.update({f"Hard to find: {k}": v[:80] for k, v in sorted(hard.items())}); TESTS["Chinese on a picture"] = zh[:120]; TESTS = {k: v for k, v in TESTS.items() if v}; PULLS["Drags"] = drags[:120]
    if steps_test:
        def write_steps(): (WORK / "steps_test").mkdir(exist_ok=True); [real_picture(d["pic"], steps_dir).save(WORK / "steps_test" / f"{k}.png") for k, d in enumerate(steps_test)]
        in_turn(write_steps)
        for k, d in enumerate(steps_test):
            w, h = d["pic"][3:5]; q, tail = step_words(d, t_rng, 3, nx.JOIN_TEST); lines, _ = step_answer(d, w, h); b = [real_box((0, a[i], a[i + 1]), w, h, k=1.8) for a in d["now"] if a[0] not in ("type", "key", "scroll") for i in range(1, len(a), 2)]
            PULLS.setdefault("Real drags" if d["now"][0][0] == "drag" else f"Real long tasks on {d['os'].capitalize()}", []).append((WORK / "steps_test" / f"{k}.png", q, lines + ("\nnext " + tail if tail else ""), b))
    say("tests of the new kinds:", {k: len(v) for k, v in [*TESTS.items(), *PULLS.items()] if k.startswith(("Hard", "Chinese", "Drags", "Real", "Clicks by people on W"))}, len(NEXT_TEXT), "typed,", len(CHAINS), "whole tasks")
def score(part=1, last=False):                                 # the GPUs share the work
    model.eval(); t = time.time(); jobs = [("click", name, k) for name, items in TESTS.items() for k in range(0, len(items), part)]; T = range(0, len(TESTS_TEXT), 40 if SMOKE else part)
    jobs += [("typed", "", k) for k in T] + [("spoken", "", k) for k in T if TESTS_TEXT[k][4]]; got = {}
    U = range(0, len(NEXT_TEXT), 40 if SMOKE else part); jobs += [("next", "", k) for k in U] + [("chain", "", k) for k in range(0, len(CHAINS), 13 if SMOKE else part)] + [("pull", name, k) for name, v in PULLS.items() for k in range(0, len(v), part)]
    jobs += [("look", (name, z), k) for z in range(len(LOOKS)) for name in ("GroundCUA held-out", "ScreenSpot-v2 desktop") for k in range(0, len(TESTS.get(name, [])), part)] if last else []
    for job in jobs[RANK::WORLD]:
        kind, name, k = job; got[job] = hit(*TESTS[name][k]) if kind == "click" else hit(*TESTS[name[0]][k], *LOOKS[name[1]]) if kind == "look" else pulled(*PULLS[name][k]) if kind == "pull" else nx.run_chain(act, CHAINS[k][1]) if kind == "chain" else act(*NEXT_TEXT[k][1:3]) if kind == "next" else act(TESTS_TEXT[k][1], TESTS_TEXT[k][2] if kind == "typed" else sound(TESTS_TEXT[k][4]))
    got = merge(got); res, miss = {"hits": {}}, []
    for name, items in TESTS.items(): hs, zs = zip(*[got["click", name, k] for k in range(0, len(items), part)]); res[name + " + close-up"] = f"{sum(zs)}/{len(zs)} = {100*sum(zs)/len(zs):.1f}%"; res[name] = f"{sum(hs)}/{len(hs)} = {100*sum(hs)/len(hs):.1f}%"; res["hits"][name] = hs
    rate = lambda v: f"{sum(v)}/{len(v)} = {100 * sum(v) / len(v):.1f}%"
    for z, (look, part_, close, *grid) in enumerate(LOOKS if last else []):       # which way to look is quick and still right
        for name in ("GroundCUA held-out", "ScreenSpot-v2 desktop"):
            if v := [x for job, x in got.items() if job[:2] == ("look", (name, z))]: res[f"{name}, look {look}, close-up {part_} at {close}{', with grid' if any(grid) else ''}"] = rate([b for _, b in v])
    for name in PULLS:
        if v := [x for job, x in got.items() if job[:2] == ("pull", name)]: res[name + ", first action"], res[name + ", all of it"] = rate([a for a, _ in v]), rate([b for _, b in v])
    whole = collections.defaultdict(list); [whole[CHAINS[job[2]][0]].append(x) for job, x in got.items() if job[0] == "chain"]; miss += [("whole task", k, *x[2]) for k, v in whole.items() for x in v if x[2]]
    if whole: res["whole tasks"] = {k: f"{sum(a == n for a, n, _ in v)}/{len(v)} done, {sum(a for a, _, _ in v)}/{sum(n for _, n, _ in v)} screens before the first mistake" for k, v in whole.items()}
    for way in ("typed", "spoken", "next"):
        by = collections.defaultdict(list); tests = NEXT_TEXT if way == "next" else TESTS_TEXT
        for k in U if way == "next" else T:
            if (way, "", k) not in got: continue
            kind, _, q, w = tests[k][:4]; ok = right(got[way, "", k], w); by[kind].append(ok)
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
save(); res = score(G.get("SCORE_PART", 1), last=True); model.eval(); ASKS = ["make me a grocery list of milk, eggs, bread and two kilos of chicken", "write an email to my boss saying I'm sick today and can't come in", "write a to do list for moving to a new apartment"]
if MAIN: res["writing"] = {q: free(q) for q in ASKS}; res["questions"] = {q: free(q, TESTS["GroundCUA held-out"][k][0]) for k, q in enumerate(TELL_TEST[:2])}
if WORLD > 1: dist.barrier(); dist.destroy_process_group()
if not MAIN: sys.exit(0)
res.update(steps=step, screens=step * ACCUM * WORLD, minutes_trained=TRAIN_MINUTES, max_tokens=MAX_TOKENS, next_at=nxt[0], settings=G); (OUT / "scores_omni.json").write_text(json.dumps(res, indent=1)); print("SCORES", json.dumps(show(res), indent=1)); [print("MISS", m) for m in res["misses"][:25]]; sys.stdout.flush()

if not G.get("EXPORT", True): print("ALL DONE, nothing exported"); sys.exit(0)

# ---------- one file again, and the small files for laptops (omni_export.py) ----------
del model, opt; lora.clear(); gc.collect(); shutil.rmtree(WORK / "images", ignore_errors=True)
if DEVICE == "cuda": torch.cuda.empty_cache()
p = subprocess.run([sys.executable, str(Path(__file__).parent / "omni_export.py"), str(OUT / "swooplet_lora.safetensors"), str(OUT), *(["--no-gguf"] if SMOKE or not G.get("GGUF", True) else []), *(["--full"] if G.get("KEEP_FULL", True) else [])], env={**os.environ, "WORK": str(WORK), "BASE": BASE, "REV": REV or "", "NAME": G.get("NAME", "Swooplet-Omni-2B")})
print("ALL DONE" if p.returncode == 0 else "TRAINED, BUT THE EXPORT FAILED: run omni_export.py on swooplet_lora.safetensors", flush=True)
