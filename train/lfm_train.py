# Swooplet on LFM2.5-VL-450M: train, score, export. Runs in Colab next to lfm_data.py:
#   TRAIN_MINUTES = 90; %run -i /content/lfm_train.py
# or on Kaggle with both GPUs (see build_kaggle.py):
#   SWOOPLET='{"TRAIN_MINUTES": 240}' torchrun --nproc_per_node 2 lfm_train.py
# Every screenshot is used with many commands at once (clicks plus scroll/type/key/wait), so each
# second of GPU time teaches far more than one click. Saves to /content/out and Drive when mounted.
import os, sys, json, math, random, re, time, hashlib, subprocess, shutil, io, gc, threading, collections, queue
from pathlib import Path
from concurrent.futures import ThreadPoolExecutor
SMOKE = os.environ.get("SWOOPLET_SMOKE")          # local code test only: tiny random model
G = {**globals(), **json.loads(os.environ.get("SWOOPLET", "{}"))}
RANK, WORLD = int(os.environ.get("RANK", 0)), int(os.environ.get("WORLD_SIZE", 1)); MAIN = RANK == 0
os.environ.update(TOKENIZERS_PARALLELISM="false", USE_HUB_KERNELS="NO", HF_HUB_DISABLE_PROGRESS_BARS="1", PYTORCH_CUDA_ALLOC_CONF="expandable_segments:True", PYTORCH_ALLOC_CONF="expandable_segments:True")   # optional speed add-on off: the two processes clash while installing it
KAGGLE = Path("/kaggle/working").exists()
TRAIN_MINUTES = G.get("TRAIN_MINUTES", 90)
MAX_TOKENS = 80 if SMOKE else G.get("MAX_TOKENS", 600)             # picture size: 600 tokens = about 0.6 megapixels
BATCH, ACCUM = G.get("BATCH", 2), G.get("ACCUM", 4)      # 4 at once does not fit in 16 GB
LR, LR_VISION, SEED = G.get("LR", 6e-5), G.get("LR_VISION", 2e-5), 7
MAC_EVERY = G.get("MAC_EVERY", 7)                   # one in this many pictures is from the small Mac set
CLICKS, OTHERS = G.get("CLICKS", 12), 3                             # commands per screenshot
START_FROM = G.get("START_FROM")                  # folder of an earlier round, to keep training it
if START_FROM == "attached": START_FROM = str(Path(__import__("glob").glob("/kaggle/input/**/swooplet-lfm/model.safetensors", recursive=True)[0]).parent)
BASE, DATASET, HF = "LiquidAI/LFM2.5-VL-450M", "ServiceNow/GroundCUA", "https://huggingface.co"
if SMOKE:
    WORK, KEEP = Path(SMOKE), [Path(SMOKE) / "out"]; sys.path.insert(0, str(Path(__file__).parent))
elif KAGGLE:
    WORK, KEEP = Path("/tmp/swooplet"), [Path("/kaggle/working/out")]; sys.path.insert(0, str(Path(__file__).parent))
else:
    WORK = Path("/content/swooplet"); KEEP = [Path("/content/out")]
    if Path("/content/drive/MyDrive").exists(): KEEP.append(Path("/content/drive/MyDrive/swooplet/lfm"))
    subprocess.run([sys.executable, "-m", "pip", "install", "-q", "transformers==5.27.1"], check=True); sys.path.insert(0, "/content")
for d in [WORK, *KEEP]: d.mkdir(parents=True, exist_ok=True)
import torch, requests
from PIL import Image
from lfm_data import list_task, list_tests, click_command, real_click, other_command, test_commands, same_action, spoken_name, TEST_CLICK
Image.MAX_IMAGE_PIXELS = None
DEVICE = "cuda" if torch.cuda.is_available() else "cpu"
import torch.distributed as dist
if DEVICE == "cuda": torch.cuda.set_device(int(os.environ.get("LOCAL_RANK", 0)))
if WORLD > 1:
    from datetime import timedelta
    dist.init_process_group("nccl" if DEVICE == "cuda" else "gloo", timeout=timedelta(hours=3))
def say(*a):
    if MAIN: print(*a, flush=True)
def in_turn(fn):                                   # the first GPU's process downloads, the other then finds the files there
    if MAIN: out = fn()
    if WORLD > 1: dist.barrier()
    if not MAIN: out = fn()
    return out
def merge(d):                                      # put together the parts that each process worked out
    if WORLD == 1: return d
    parts = [None] * WORLD; dist.all_gather_object(parts, d); return {k: v for p in parts for k, v in p.items()}
assert SMOKE or DEVICE == "cuda", "No GPU"
say("GPU:", WORLD, "x", torch.cuda.get_device_name(0) if DEVICE == "cuda" else "cpu", "| saving to", *KEEP, "|", TRAIN_MINUTES, "minutes")

def keep(path):                                    # copy a file or folder to every safe place
    for d in KEEP[1:]:
        (shutil.copytree if Path(path).is_dir() else shutil.copy)(path, d / Path(path).name, **({"dirs_exist_ok": True} if Path(path).is_dir() else {}))

# ---------- data ----------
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
    rows = []
    with tarfile.open(fetch(f"{HF}/datasets/{DATASET}/resolve/main/instruction_tuning.tar.gz", WORK / "it.tar.gz")) as t:
        for m in t:
            if m.isfile() and m.name.endswith(".json"): rows += json.load(t.extractfile(m))
    return rows
def usable(r):
    x1, y1, x2, y2 = r["bbox"]; return bool(r.get("instruction")) and x2 - x1 >= 6 and y2 - y1 >= 6
def is_heldout(i): return int(hashlib.sha256(i.encode()).hexdigest(), 16) % 25 == 0   # always the same split

rng = random.Random(SEED)
rows = [r for r in in_turn(load_rows) if "bbox" in r and usable(r)]
rows.sort(key=lambda r: (r["id"], r["instruction"]))
by_app = {}
for r in rows: by_app.setdefault((is_heldout(r["id"]), r["platform"]), []).append(r)
def balanced(held, n):                             # always picks the same 200 test clicks
    pools = [list(v) for (h, _), v in sorted(by_app.items()) if h == held]
    for p in pools: rng.shuffle(p)
    out = []
    while pools and len(out) < n:
        pools = [p for p in pools if p]; out += [p.pop() for p in pools]
    return out[:n]
balanced(False, 6000); held_rows = balanced(True, 200)
if SMOKE: held_rows = [r for r in rows if (Path(SMOKE) / "images" / r["platform"] / f"{r['id']}.png").exists()][:2]
screens = collections.defaultdict(list)            # training screenshots -> all their elements
names_on = collections.defaultdict(collections.Counter)
for r in rows:
    names_on[r["id"]][str(r.get("text") or "").strip().lower()] += 1
    if SMOKE or not is_heldout(r["id"]): screens[r["id"]].append(r)
held_names = {r["id"]: names_on[r["id"]] for r in held_rows}
apps = collections.defaultdict(list)
for i, v in screens.items(): apps[v[0]["platform"]].append(i)
for v in apps.values(): rng.shuffle(v)
order, pools = [], [v for _, v in sorted(apps.items())]
while pools:
    pools = [p for p in pools if p]; order += [p.pop() for p in pools]
TEXTS = list({r["text"].strip() for r in rows[::7] if 2 < len(str(r.get("text") or "").strip()) < 40 and str(r["text"]).isascii() and "\n" not in str(r["text"])})[:40000]
test_texts = {c.split("\n")[0][5:] for k, _, c in test_commands() if k == "type"}
pools_of = collections.defaultdict(list)            # named elements per program, for lists of buttons
for v in screens.values(): pools_of[v[0]["platform"]] += [r for r in v if str(r.get("text") or "").strip()]
list_keys = sorted(k for k, v in pools_of.items() if SMOKE or len({str(r["text"]).lower() for r in v}) >= 30)
LIST_TESTS = list_tests([r for r in held_rows if r["platform"] in pools_of], pools_of); LIST_EVERY = G.get("LIST_EVERY", 8)
assert LIST_EVERY == 0 or LIST_EVERY > BATCH
del rows, by_app; gc.collect()
say(len(order), "training screenshots with", sum(len(v) for v in screens.values()), "elements |", len(held_rows), "held-out clicks")

def image_path(r): return WORK / "images" / r["platform"] / f"{r['id']}.png"
def get_image(r):
    from urllib.parse import quote
    return fetch(f"{HF}/datasets/{DATASET}/resolve/main/images/{quote(r['platform'])}/{r['id']}.png", image_path(r))

mac, mac_test = {}, []                             # real Mac screenshots, Apache-2.0
def load_mac():
    import pyarrow.parquet as pq
    d = WORK / "mac"; d.mkdir(exist_ok=True)
    for k in range(3):
        f = fetch(f"{HF}/datasets/macpaw-research/Screen2AX-Task/resolve/main/data/train-0000{k}-of-00003.parquet", d / f"{k}.parquet")
        for b in pq.ParquetFile(f).iter_batches(64):
            for r in b.to_pylist():
                img = r["image"]["bytes"]; h = hashlib.sha256(img).hexdigest(); p = d / f"{h}.png"
                if not p.exists(): p.write_bytes(img)
                box = [r["x1"], r["y1"], r["x2"], r["y2"]]
                if box[2] - box[0] >= 4 and box[3] - box[1] >= 4 and r["command"]: mac.setdefault(h, []).append((p, box, r["command"], r["visual_description"]))
    for h in sorted(mac):
        if int(h, 16) % 20 == 0: mac_test.extend(mac.pop(h)[:2])
if not SMOKE:
    try: in_turn(load_mac); say(len(mac), "Mac screenshots,", len(mac_test), "held-out Mac clicks")
    except Exception as e: print("no Mac data:", repr(e)[:200])

# clicks that people really made on Mac and Windows (AgentNet, MIT), prepared by agentnet_prep.py in another notebook
real, real_test, REAL_SHARE = [], [], G.get("REAL_SHARE", 0.45)
def real_picture(p):
    with open(real_dir / p[0], "rb") as f: f.seek(p[1]); return Image.open(io.BytesIO(f.read(p[2])))
def real_box(c, w, h, k=1.0): return (max(0, (c[1] - .012 * k) * w), max(0, (c[2] - .012 * k) * h), min(w, (c[1] + .012 * k) * w), min(h, (c[2] + .012 * k) * h))   # only the point is known, so take a small area around it
found = [Path(G["REAL_DIR"]) / "agentnet.jsonl"] if G.get("REAL_DIR") else [Path(x) for x in __import__("glob").glob("/kaggle/input/**/agentnet.jsonl", recursive=True)] if KAGGLE else []
if found:
    real_dir = found[0].parent
    for l in open(found[0]):
        d = json.loads(l)
        if int(hashlib.sha256(d["task"].encode()).hexdigest(), 16) % 40: real.append(d)
        elif d["os"] == "mac": real_test.append(d)
    real.sort(key=lambda d: d["pic"]); random.Random(SEED).shuffle(real); real_test.sort(key=lambda d: d["pic"]); random.Random(SEED).shuffle(real_test); real_test = real_test[:200]
    def write_tests():
        (WORK / "real_test").mkdir(exist_ok=True)
        for k, d in enumerate(real_test): real_picture(d["pic"]).save(WORK / "real_test" / f"{k}.png")
    in_turn(write_tests); say(len(real), "pictures with clicks by people:", dict(collections.Counter(d["os"] for d in real)), "with", sum(len(d["clicks"]) for d in real), "clicks |", len(real_test), "held out")
else: assert not G.get("NEED_REAL"), "the prepared AgentNet data is not attached to this notebook"

# ---------- model ----------
from transformers import AutoProcessor, AutoConfig, Lfm2VlForConditionalGeneration
src = START_FROM or (WORK / "base" if SMOKE else BASE)
processor = AutoProcessor.from_pretrained(src); tok = processor.tokenizer
if SMOKE:
    cfg = AutoConfig.from_pretrained(src); cfg.text_config.num_hidden_layers = 3; cfg.text_config.layer_types = cfg.text_config.layer_types[:3]; cfg.vision_config.num_hidden_layers = 2
    model = Lfm2VlForConditionalGeneration(cfg)
else:
    model, info = Lfm2VlForConditionalGeneration.from_pretrained(src, dtype=torch.float32, output_loading_info=True)
    assert not [k for k in info["missing_keys"] if "lm_head" not in k] and not info["unexpected_keys"], info      # every trained weight must really be used
    say("starting from", src)
model.float().to(DEVICE)
if G.get("SAVE_MEMORY", True): model.model.vision_tower.gradient_checkpointing_enable(gradient_checkpointing_kwargs={"use_reentrant": False})
IMG = model.config.image_token_id
ids = lambda s: tok(s, add_special_tokens=False)["input_ids"]
NUM = torch.tensor([ids(f" {n:03d}")[-1] for n in range(1000)]); NUM_OF = {t: n for n, t in enumerate(NUM.tolist())}
assert len(NUM_OF) == 1000 and len(ids(" 087")) == 2, "numbers are not single tokens"

def fit(w, h, most=None, grow=1.0):                # same size the app will send: multiples of 32, at most MAX_TOKENS blocks
    most = most or MAX_TOKENS; s = min(grow, math.sqrt(most * 1024 / (w * h))); W, H = max(2, round(w * s / 32)), max(2, round(h * s / 32))
    while W * H > most: W, H = (W - 1, H) if W / H > w / h else (W, H - 1)
    return W * 32, H * 32
HEAD = "<|startoftext|><|im_start|>user\n<image>"
def see(img, most=None, grow=1.0):
    img = img.convert("RGB"); img = img.resize(fit(*img.size, most, grow), Image.LANCZOS)
    o = processor(text=HEAD, images=img, return_tensors="pt", do_image_splitting=False, max_image_tokens=max(MAX_TOKENS, most or 0), min_image_tokens=4, add_special_tokens=False)
    assert [x * 16 for x in o["spatial_shapes"][0].tolist()] == [img.height, img.width], (o["spatial_shapes"], img.size)
    return o
ASK, NEXT = ids("<|im_end|>\n<|im_start|>assistant\n"), ids("\n<|im_start|>user\n")
END = ids("<|im_end|>")

def xy(box, w, h): return min(999, max(0, int(1000 * (box[0] + box[2]) / 2 / w))), min(999, max(0, int(1000 * (box[1] + box[3]) / 2 / h)))
LIST_HEAD = "<|startoftext|><|im_start|>user\nOn screen:\n"
def list_ids(text): return ids(LIST_HEAD) + ids(text.replace("<", "(").replace("|", "/") + "\n\n")
def build(img, turns, size, most=None, grow=1.0):                       # turns: (command, answer, box or None); img may also be a list of buttons as text
    if isinstance(img, str): o, seq = {}, list_ids(img)
    else: o = see(img, most, grow); seq = o["input_ids"][0].tolist()
    lab = [-100] * len(seq); soft = [(-1, 0.0)] * len(seq)
    for k, (q, a, box) in enumerate(turns):
        pre = (NEXT if k else []) + ids(q.replace("<", "(").replace("|", "/")) + ASK
        seq += pre; lab += [-100] * len(pre); soft += [(-1, 0.0)] * len(pre)
        out = ids(a) + END; s = [(-1, 0.0)] * len(out)
        if box:                                    # a near miss is nearly right: spread the target over the element
            pos = [j for j, t in enumerate(out) if t in NUM_OF][-2:]
            for j, c, span in zip(pos, xy(box, *size), ((box[2] - box[0]) / size[0], (box[3] - box[1]) / size[1])):
                assert NUM_OF[out[j]] == c; s[j] = (c, min(12.0, max(1.5, span * 1000 / 6)))
        seq += out; lab += out; soft += s
    return {"ids": seq, "lab": lab, "soft": soft, **{k: o[k] for k in ("pixel_values", "pixel_attention_mask", "spatial_shapes") if k in o}}

CLOSE, CLOSE_TOKENS, CLOSE_GROW = G.get("CLOSE", 0.45), 200, 1.6       # the app looks twice: the whole screen, then a close-up around the first answer
SMALL_LOOK = G.get("SMALL_LOOK", 0.5)
def view(img, els, rng):                           # whole screen, a large part of it, or a close-up like the app's second look
    r, (w, h) = rng.random(), img.size
    if r < CLOSE and els:
        f = rng.uniform(0.2, 0.45); cw, ch = int(f * w), int(f * h); b = rng.choice(els)[2]
        x, y = (int(min(max(0, (b[k] + b[k + 2]) / 2 - c * rng.uniform(0.12, 0.88)), full - c)) for k, c, full in ((0, cw, w), (1, ch, h))); part = (x, y, x + cw, y + ch); least = 1
        size = (rng.randint(110, 300), rng.uniform(1.0, CLOSE_GROW))
    elif r < CLOSE + 0.12:
        f, g = rng.uniform(0.5, 1), rng.uniform(0.5, 1); x, y = int(rng.random() * (1 - f) * w), int(rng.random() * (1 - g) * h); part = (x, y, x + int(f * w), y + int(g * h)); least = min(3, len(els)); size = (None, 1.0)
    else: return img, els, (rng.randint(MAX_TOKENS * 2 // 5, MAX_TOKENS) if rng.random() < SMALL_LOOK else None, 1.0)     # some whole screens are smaller, for a quicker first look
    inside = [(q, a, (b[0] - part[0], b[1] - part[1], b[2] - part[0], b[3] - part[1])) for q, a, b in els if b[0] >= part[0] and b[1] >= part[1] and b[2] <= part[2] and b[3] <= part[3]]
    return (img.crop(part), inside, size) if len(inside) >= max(1, least) else (img, els, (None, 1.0))

def sample(n):                                     # the n-th training picture with its commands
    rng = random.Random(SEED * 1_000_003 + n)
    few = False
    if LIST_EVERY and (n // WORLD) % LIST_EVERY == 1:          # no picture: the numbered list of what is on the screen
        t = list_task(rng, pools_of[rng.choice(list_keys)], names=TEXTS); turns = [(q[:500], a, None) for q, a in t[1] if a.split("\n")[0][5:] not in test_texts]
        return build(t[0], turns, None) if turns else None
    if mac and n % MAC_EVERY == 3:
        ls = mac[mac_order[(n // MAC_EVERY) % len(mac_order)]]; img = Image.open(ls[0][0])
        from lfm_data import speak
        els = [("click", speak(c if rng.random() < 0.75 or not v else "click the " + v, rng), b) for _, b, c, v in rng.sample(ls, min(CLICKS, len(ls)))]
    elif real and rng.random() < REAL_SHARE:
        d = real[n % len(real)]; img = real_picture(d["pic"]); path = None; els = []; few = True
        for c in rng.sample(d["clicks"], min(CLICKS, len(d["clicks"]))): verb, q = real_click(c, rng); els.append((verb, q, real_box(c, *img.size)))
    else:
        i = order[n % len(order)]; rs = screens[i]; path = get_image(rs[0]); img = Image.open(path); els = []
        for r in rng.sample(rs, min(CLICKS * 2, len(rs))):   # extra ones, because a close-up shows only some of them
            c = click_command(r, names_on[i], rng)
            if c: els.append((*c, r["bbox"]))
    img.load()
    if not (mac and n % MAC_EVERY == 3) and path and not SMOKE and shutil.disk_usage(WORK).free < 12e9: path.unlink(missing_ok=True)   # never fill the disk
    img, els, size = view(img, [(q, v, b) for v, q, b in els], rng); w, h = img.size; turns = []; els = els[:CLICKS]
    for q, v, b in els:
        if 0 <= b[0] < b[2] <= w + 2 and 0 <= b[1] < b[3] <= h + 2: turns.append((q[:500], "{} {:03d} {:03d}".format(v, *xy(b, w, h)), b))
    for _ in range(OTHERS if not few else 1):
        q, a = other_command(rng, TEXTS)
        if a.split("\n")[0][5:] not in test_texts: turns.append((q, a, None))
    rng.shuffle(turns); return build(img, turns, (w, h), *size) if turns else None
mac_order = sorted(mac); random.Random(SEED).shuffle(mac_order)

def collate(xs):
    L = max(len(x["ids"]) for x in xs); pad = tok.pad_token_id or 0
    t = lambda k, v, dt=torch.long: torch.tensor([list(x[k]) + [v] * (L - len(x[k])) for x in xs], dtype=dt)
    soft = [x["soft"] + [(-1, 0.0)] * (L - len(x["soft"])) for x in xs]
    pics = [x for x in xs if "pixel_values" in x]; P = max(int(x["spatial_shapes"][0].prod()) for x in pics)      # no empty padding beyond the biggest picture of the batch
    cut = lambda v: v[:, :P] if v.shape[1] >= P else torch.cat([v, v.new_zeros(1, P - v.shape[1], *v.shape[2:])], 1)
    return {"input_ids": t("ids", pad), "attention_mask": torch.tensor([[1] * len(x["ids"]) + [0] * (L - len(x["ids"])) for x in xs]), "labels": t("lab", -100),
            "center": torch.tensor([[c for c, _ in s] for s in soft]), "sigma": torch.tensor([[g for _, g in s] for s in soft]),
            "pixel_values": torch.cat([cut(x["pixel_values"]) for x in pics]), "pixel_attention_mask": torch.cat([cut(x["pixel_attention_mask"]) for x in pics]), "spatial_shapes": torch.cat([x["spatial_shapes"] for x in pics])}

PER_BATCH = G.get("PER_BATCH", 60 * BATCH)           # about the number of answer tokens in a batch, so every answer counts the same
def loss_on(b):
    b = {k: v.to(DEVICE, non_blocking=True) for k, v in b.items()}; lab, c, g = b.pop("labels")[:, 1:], b.pop("center")[:, 1:], b.pop("sigma")[:, 1:]
    with torch.autocast(DEVICE, dtype=torch.float16, enabled=DEVICE == "cuda"):
        h = model.model(**b, use_cache=False).last_hidden_state[:, :-1]
        m = lab != -100; logits = model.lm_head(h[m])
    lp = torch.log_softmax(logits.float(), -1); lab, c, g = lab[m], c[m], g[m]; nll = -lp.gather(1, lab[:, None])[:, 0]
    n = c >= 0
    if n.any():
        grid = torch.arange(1000, device=lp.device)[None].float(); w = torch.softmax(-((grid - c[n][:, None].float()) ** 2) / (2 * g[n][:, None].float() ** 2), -1)
        nll = nll.clone(); nll[n] = -(w * lp[n][:, NUM.to(lp.device)]).sum(-1)
    return nll.sum() / PER_BATCH, nll.mean().item()

# ---------- scoring ----------
def act(img, text, most=None, grow=1.0):
    o = {} if isinstance(img, str) else see(img, most, grow); seq = torch.tensor([(list_ids(img) if isinstance(img, str) else o["input_ids"][0].tolist()) + ids(text.replace("<", "(").replace("|", "/")) + ASK])
    with torch.inference_mode(), torch.autocast(DEVICE, dtype=torch.float16, enabled=DEVICE == "cuda"):
        out = model.generate(input_ids=seq.to(DEVICE), attention_mask=torch.ones_like(seq).to(DEVICE), **{k: o[k].to(DEVICE) for k in ("pixel_values", "pixel_attention_mask", "spatial_shapes") if k in o}, max_new_tokens=4 if SMOKE else 48, do_sample=False, eos_token_id=END[0], pad_token_id=tok.pad_token_id or 0)
    return tok.decode(out[0, seq.shape[1]:], skip_special_tokens=True).strip()
def point(a):
    m = re.match(r"(?:click|double|right) (\d{3}) (\d{3})", a); return ((int(m[1]) + 0.5) / 1000, (int(m[2]) + 0.5) / 1000) if m else None
def hit(path, text, box):                          # (right at the first look, right after the close-up)
    with Image.open(path) as im:
        im = im.convert("RGB"); w, h = im.size; inside = lambda p: int(bool(p and box[0] <= p[0] * w <= box[2] and box[1] <= p[1] * h <= box[3])); p = point(act(im, text))
        if not p: return 0, 0
        cw, ch = int(0.3 * w), int(0.3 * h); x, y = int(min(max(0, p[0] * w - cw / 2), w - cw)), int(min(max(0, p[1] * h - ch / 2), h - ch)); q = point(act(im.crop((x, y, x + cw, y + ch)), text, CLOSE_TOKENS, CLOSE_GROW))
    return inside(p), inside(((x + q[0] * cw) / w, (y + q[1] * ch) / h) if q else p)
def screenspot():
    import zipfile
    b = f"{HF}/datasets/OS-Copilot/ScreenSpot-v2/resolve/main"; data = json.loads(fetch(f"{b}/screenspot_desktop_v2.json", WORK / "ss.json").read_text()); z = zipfile.ZipFile(fetch(f"{b}/screenspotv2_image.zip", WORK / "ss.zip"))
    names = {Path(n).name: n for n in z.namelist() if not n.startswith("__MACOSX")}; out = []
    for d in data:
        p = WORK / "ss" / d["img_filename"]
        if not p.exists(): p.parent.mkdir(exist_ok=True); p.write_bytes(z.read(names[d["img_filename"]]))
        x, y, w, h = d["bbox"]; out.append((p, d["instruction"], (x, y, x + w, y + h)))
    return out
in_turn(lambda: list(ThreadPoolExecutor(8).map(get_image, held_rows)))
TESTS = {"GroundCUA held-out": [(image_path(r), r["instruction"], r["bbox"]) for r in held_rows]}
TESTS["Spoken clicks"] = [(image_path(r), random.Random(r["id"]).choice(TEST_CLICK).format(n=n), r["bbox"]) for r in held_rows if (n := spoken_name(r, held_names[r["id"]]))]
if not SMOKE: TESTS["ScreenSpot-v2 desktop"] = in_turn(screenspot)
if mac_test: TESTS["Mac clicks"] = [(p, c, b) for p, b, c, _ in mac_test][:150]
if real_test: TESTS["Clicks by people on Mac"] = [(WORK / "real_test" / f"{k}.png", "click " + d["clicks"][0][3], real_box(d["clicks"][0], *d["pic"][3:5], k=1.8)) for k, d in enumerate(real_test) if d["clicks"][0][0] == "click"]
def score(part=1):                                 # the GPUs share the work
    model.eval(); t = time.time(); cmds = test_commands()[::40 if SMOKE else part]
    jobs = [("click", name, k) for name, items in TESTS.items() for k in range(0, len(items), part)] + [("cmd", "", k) for k in range(len(cmds))] + [("list", "", k) for k in range(0, len(LIST_TESTS), 20 if SMOKE else part)]
    got = {}
    for job in jobs[RANK::WORLD]:
        kind, name, k = job
        if kind == "click": got[job] = hit(*TESTS[name][k])
        elif kind == "list": got[job] = act(LIST_TESTS[k][1], LIST_TESTS[k][2])
        else: got[job] = act(Image.open(image_path(held_rows[k % len(held_rows)])), cmds[k][1])
    got = merge(got); res, by, miss = {"hits": {}}, collections.defaultdict(list), []
    for name, items in TESTS.items():
        hs, zs = zip(*[got["click", name, k] for k in range(0, len(items), part)]); res[name + " + close-up"] = f"{sum(zs)}/{len(zs)} = {100*sum(zs)/max(1,len(zs)):.1f}%"; res[name] = f"{sum(hs)}/{len(hs)} = {100*sum(hs)/max(1,len(hs)):.1f}%"; res["hits"][name] = hs
    for k, (kind, q, want) in enumerate(cmds):
        ok = same_action(got["cmd", "", k], want); by[kind].append(ok)
        if not ok: miss.append((q, want, got["cmd", "", k]))
    for k in range(0, len(LIST_TESTS), 20 if SMOKE else part):
        name, _, q, want = LIST_TESTS[k]; by[name].append(got["list", "", k] == want)
        if not by[name][-1]: miss.append((q, want, got["list", "", k]))
    for k, v in by.items(): res[k] = f"{sum(v)}/{len(v)}"
    res["misses"] = miss[:40]; res["minutes"] = round((time.time() - t) / 60, 1); model.train(); return res
show = lambda r: {k: v for k, v in r.items() if k not in ("hits", "misses")}

# ---------- train ----------
vision = [p for n, p in model.named_parameters() if "vision" in n]; text = [p for n, p in model.named_parameters() if "vision" not in n]
opt = torch.optim.AdamW([{"params": text, "lr": LR, "k": LR}, {"params": vision, "lr": LR_VISION, "k": LR_VISION}], betas=(0.9, 0.98), weight_decay=0.01, fused=DEVICE == "cuda")
scaler = torch.amp.GradScaler(DEVICE, init_scale=1024, enabled=DEVICE == "cuda")
def save(name):
    if not MAIN: return
    d = KEEP[0] / name; tmp = KEEP[0] / (name + ".tmp"); shutil.rmtree(tmp, ignore_errors=True)
    from safetensors.torch import save_file
    tmp.mkdir(); model.config.save_pretrained(tmp); processor.save_pretrained(tmp)
    if getattr(model, "generation_config", None): model.generation_config.save_pretrained(tmp)
    sd = {k: v.detach().to(torch.float16).cpu().contiguous() for k, v in model.state_dict().items()}
    if torch.equal(sd.get("lm_head.weight", torch.zeros(1)), next((v for k, v in sd.items() if k.endswith("embed_tokens.weight")), torch.ones(1))): sd.pop("lm_head.weight")
    sd = {(k.replace("model.vision_tower.", "model.vision_tower.vision_model.", 1) if ".vision_model." not in k else k): v for k, v in sd.items()}   # the names the original file uses, which the GGUF converter needs
    save_file(sd, tmp / "model.safetensors", metadata={"format": "pt"}); shutil.rmtree(d, ignore_errors=True); tmp.rename(d)
    try: keep(d)
    except Exception as e: print("copy to Drive failed:", repr(e)[:200], flush=True)

pool = ThreadPoolExecutor(G.get("WORKERS", 8)); ready = collections.deque(); nxt = [G.get("START_AT", 0) + RANK]
def safe(n):
    try: return sample(n)
    except Exception as e: return repr(e)[:160]
held = []
def batch():
    xs = []
    if held: xs.append(held.pop())
    while len(xs) < BATCH:
        while len(ready) < BATCH * 8: ready.append(pool.submit(safe, nxt[0])); nxt[0] += WORLD
        x = ready.popleft().result()
        if isinstance(x, dict) and "pixel_values" not in x and any("pixel_values" not in y for y in xs): held.append(x)      # at most one list per batch
        elif isinstance(x, dict): xs.append(x)
        else:
            stats["skipped"] += 1
            if stats["skipped"] <= 5 and x: print("skipped one:", x, flush=True)
            assert stats["skipped"] < 200 + nxt[0] // 10, "too many skipped pictures"
    return collate(xs)
stats = collections.Counter(); model.train(); step, run, t0, last_save, wait = 0, [], time.time(), time.time(), 0.0
budget, every = TRAIN_MINUTES * 60, G.get("SAVE_MINUTES", 30) * 60; params = list(model.parameters())
def clock():                                       # both processes follow the first one's clock, so they stop and save together
    v = torch.tensor([time.time() - t0, time.time() - last_save], device=DEVICE, dtype=torch.float32)
    if WORLD > 1: dist.broadcast(v, 0)
    return v.tolist()
def share_grads():                                 # average what both GPUs learned before taking the step
    for p in params:
        if p.requires_grad and p.grad is None: p.grad = torch.zeros_like(p)
    if WORLD > 1:
        for w in [dist.all_reduce(p.grad.div_(WORLD), async_op=True) for p in params if p.requires_grad]: w.wait()
while not (SMOKE and step >= 3):
    now, since = clock()
    if now >= budget: break
    if since > every: save("swooplet-lfm"); last_save = time.time(); r5 = score(5); say("saved |", show(r5), "|", r5["misses"][:4])
    done = now / budget
    for g in opt.param_groups: g["lr"] = g["k"] * min(1, (step + 1) / 60) * (0.04 + 0.96 * 0.5 * (1 + math.cos(math.pi * done)))
    for _ in range(ACCUM):
        a = time.time(); b = batch(); wait += time.time() - a
        try:
            loss, mean = loss_on(b)
            if not torch.isfinite(loss): stats["bad loss"] += 1; assert stats["bad loss"] < 50; continue
            scaler.scale(loss / ACCUM).backward(); run.append(mean)
        except torch.OutOfMemoryError:             # too big for the graphics memory: leave this one out and go on
            stats["too big"] += 1; loss = None; assert stats["too big"] < 20 + step // 20, "out of graphics memory too often"
        if loss is None: del b; gc.collect(); torch.cuda.empty_cache()
    share_grads(); scaler.unscale_(opt); torch.nn.utils.clip_grad_norm_(model.parameters(), 1.0); scaler.step(opt); scaler.update(); opt.zero_grad(set_to_none=True); step += 1
    if step % (25 if step < 200 else 100) == 0 or SMOKE:
        el, n = time.time() - t0, step * BATCH * ACCUM * WORLD
        say(f"step {step} | {n} screens | loss {sum(run)/max(1,len(run)):.3f} | {el/60:.1f} min | {el/n:.2f}s per screen, {100*wait/el:.0f}% waiting for pictures | {torch.cuda.max_memory_allocated()/1e9 if DEVICE == 'cuda' else 0:.1f} GB | {dict(stats)}"); run = []
pool.shutdown(wait=False, cancel_futures=True)
bad = sum(int((~torch.isfinite(p)).sum()) for p in model.parameters()); say("TRAINED", step, "steps |", step * BATCH * ACCUM * WORLD, "screens | bad weights", bad); assert bad == 0
save("swooplet-lfm")
res = score()
if WORLD > 1: dist.barrier(); dist.destroy_process_group()
if not MAIN: sys.exit(0)
res.update(steps=step, screens=step * BATCH * ACCUM * WORLD, minutes_trained=TRAIN_MINUTES, max_tokens=MAX_TOKENS, next_at=nxt[0])
f = KEEP[0] / "scores_lfm.json"; f.write_text(json.dumps(res, indent=1)); keep(f); print("SCORES", show(res)); print("MISSES", res["misses"][:12], flush=True)

# ---------- test pack, so the small exported file can be scored on the Mac on the same clicks ----------
import zipfile
pack = KEEP[0] / "testpack.zip"; meta = []
with zipfile.ZipFile(pack, "w", zipfile.ZIP_STORED) as z:
    for name, items in TESTS.items():
        for k in range(0, len(items), max(1, len(items) // 60)):
            path, text, box = items[k]
            with Image.open(path) as im: w, h = im.size; small = im.convert("RGB").resize(fit(w, h), Image.LANCZOS)
            buf = io.BytesIO(); small.save(buf, "PNG"); fn = f"{len(meta):04d}.png"; z.writestr(fn, buf.getvalue())
            meta.append({"test": name, "file": fn, "text": text, "box": [box[0] / w, box[1] / h, box[2] / w, box[3] / h], "gpu_hit": res["hits"][name][k]})
    z.writestr("tests.json", json.dumps({"clicks": meta, "commands": test_commands(), "lists": LIST_TESTS}))
keep(pack); print("test pack", len(meta), "clicks", round(pack.stat().st_size / 1e6), "MB", flush=True)

# ---------- export ----------
if not SMOKE:
    lc = WORK / "llama.cpp"
    sh = lambda c: (lambda p: (_ for _ in ()).throw(RuntimeError((p.stdout + p.stderr)[-2500:])) if p.returncode else None)(subprocess.run(c, shell=True, capture_output=True, text=True))
    if not (lc / "build/bin/llama-quantize").exists():
        sh(f"rm -rf {lc} && git clone -q --depth 1 https://github.com/ggml-org/llama.cpp {lc} && cmake -S {lc} -B {lc}/build -DLLAMA_CURL=OFF && cmake --build {lc}/build -j2 --target llama-quantize && {sys.executable} -m pip install -q {lc}/gguf-py")
    m, o = KEEP[0] / "swooplet-lfm", KEEP[0]
    sh(f"{sys.executable} {lc}/convert_hf_to_gguf.py {m} --outtype f16 --outfile {WORK}/f16.gguf")
    sh(f"{sys.executable} {lc}/convert_hf_to_gguf.py {m} --mmproj --outtype f16 --outfile {o}/Swooplet-450M.mmproj-F16.gguf")
    for q in ("Q8_0", "Q4_K_M"): sh(f"{lc}/build/bin/llama-quantize {WORK}/f16.gguf {o}/Swooplet-450M.{q}.gguf {q}")
    for g in sorted(o.glob("*.gguf")): keep(g); print(g.name, g.stat().st_size, hashlib.sha256(g.read_bytes()).hexdigest(), flush=True)
print("ALL DONE")
