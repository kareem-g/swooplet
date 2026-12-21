"""Checks the next round on a normal computer in a minute or two, without a graphics card and without any download: made-up screens, and a toy model with random numbers that learns nothing.
It runs the real builders, the real trainer for 3 steps, its tests and the export, so a mistake shows up here and not after an hour on Kaggle.
  python dry_run_next.py EMPTY_FOLDER          the all-in-one model
  python dry_run_next.py EMPTY_FOLDER --big    the bigger model (its real layers from transformers, but tiny)
  python dry_run_next.py EMPTY_FOLDER --old    the settings of the last round, which must keep working
  python dry_run_next.py EMPTY_FOLDER --measure    only the tests
Needs torch, transformers 5.27.1, pillow, numpy, requests, safetensors."""
import collections, hashlib, io, json, os, random, re, runpy, sys, threading, time
from pathlib import Path
from types import SimpleNamespace as NS
HERE = Path(__file__).parent; sys.path.insert(0, str(HERE)); BIG, OLD, MEASURE = ("--big" in sys.argv), ("--old" in sys.argv), ("--measure" in sys.argv); WORK = Path(sys.argv[1]).resolve(); INPUT = WORK / "input"; RANK = int(os.environ.get("RANK", 0))
import torch, transformers
from PIL import Image, ImageDraw
import next_data as nx
from omni_data import right
from build_kaggle import settings_of

# ---------- made-up screens ----------
def screens():
    A = "Invoice Report Photo Budget Draft Chart Layer Track Recipe Ticket Project Contact Folder Playlist Order Task Lesson Match Garden Travel".split(); B = "list panel archive details editor options overview summary history manager template group board".split(); rows = []; rng = random.Random(4)
    held = lambda i: int(hashlib.sha256(i.encode()).hexdigest(), 16) % 25 == 0
    ids = [i for i in (f"screen{k}" for k in range(400)) if held(i)][:2] + [i for i in (f"screen{k}" for k in range(40)) if not held(i)][:8]
    for k, i in enumerate(ids):
        app = ("Alpha", "Beta")[k % 2]; im = Image.new("RGB", (1280, 800), (245, 245, 245)); d = ImageDraw.Draw(im); names = rng.sample([f"{a} {b}" for a in A for b in B], 48); at = []
        for n, name in enumerate(names): x, y = 30 + n % 4 * 310, 20 + n // 4 * 60; at.append((name, (x, y, x + 130, y + 26)))
        for n in range(4): at.append(("Delete", (180, 20 + n * 120, 250, 46 + n * 120)))                     # the same name four times, in one column
        at.append(("Pin", (1240, 700, 1256, 716)))
        for name, b in at: d.rectangle(b, outline=(90, 90, 90)); d.text((b[0] + 4, b[1] + 6), name, fill=(0, 0, 0)); rows.append({"id": i, "platform": app, "text": name, "category": rng.choice(["Button", "Navigation", "Menu"]), "bbox": list(b), "instruction": f"Open the {name} control", "all_instructions": str({"functional": f"Use the {name} control here"})})
        (WORK / "images" / app).mkdir(parents=True, exist_ok=True); im.save(WORK / "images" / app / f"{i}.png")
    (WORK / "rows.json").write_text(json.dumps(rows)); return rows
def people():                                      # clicks and long tasks in the format of agentnet_prep.py and agentnet_steps.py
    from agentnet_steps import runs, pick
    def picture(folder, k): im = Image.new("RGB", (1200, 700), (30 * k % 255, 120, 160)); f = open(folder / "pics_0.bin", "ab"); pos = f.tell(); o = io.BytesIO(); im.save(o, "JPEG"); f.write(o.getvalue()); f.close(); return ["pics_0.bin", pos, len(o.getvalue()), 1200, 700]
    for n in ("agentnet", "steps"): (INPUT / n).mkdir(parents=True, exist_ok=True)
    held = lambda t: int(hashlib.sha256(t.encode()).hexdigest(), 16) % 40 == 0; names = [t for t in (f"task{k}" for k in range(400)) if held(t)][:4] + [f"task{k}" for k in range(12) if not held(f"task{k}")]
    with open(INPUT / "agentnet" / "agentnet.jsonl", "w") as f:
        for k, t in enumerate(names): f.write(json.dumps({"pic": picture(INPUT / "agentnet", k), "os": ("mac", "windows")[k % 2], "task": t, "clicks": [["click", .3, .4, 'the "Insert" tab', "Insert", "tab", 1]]}) + "\n")
    v = lambda action, code: {"value": {"action": action, "code": code, "last_step_correct": True, "last_step_redundant": False}}; found = []
    for k, t in enumerate(names):
        steps = [v('Click on the "Insert" tab to open it.', "pyautogui.click(x=0.2, y=0.1)"), v("Type it", "pyautogui.write(message='hello world')"), v("Press enter", "pyautogui.press(keys=['enter'])"), v('Drag the "Report" file to the "Archive" folder to sort it.', "pyautogui.moveTo(x=0.2, y=0.3)\npyautogui.dragTo(x=0.6, y=0.7, button='left')"), v("Save", "pyautogui.hotkey(keys=['ctrl', 's'])"), v("Scroll down", "pyautogui.scroll(-5)"), v("?", "something(else)"), v("Right-click the desktop icon", "pyautogui.rightClick(x=0.3, y=0.4)"), v("Wait", "computer.wait()"), v("Press down", "pyautogui.press(keys=['down', 'down', 'down'])")]
        for i, s in enumerate(steps): s["image"] = f"{t}_{i}.png"
        got = runs(steps); assert [g[1] for g in got] == [[["click", .2, .1], ["type", "hello world"], ["key", "enter"]], [["drag", .2, .3, .6, .7], ["key", "ctrl+s"]], [["scroll", "down", 5]], [["right", .3, .4], ["key", "down 3"]]], got
        assert got[0][3] == ['drag the "Report" file to the "Archive" folder', "press ctrl s", "scroll down"], got[0]; found += [{"image": p, "os": ("mac", "windows")[k % 2], "task": t, "now": a, "said": b, "later": c} for p, a, b, c in got]
    kept = pick(found, 40); assert kept[0]["now"][0][0] == "drag" and len({t["image"] for t in kept}) == len(kept)
    with open(INPUT / "steps" / "steps.jsonl", "w") as f: [f.write(json.dumps({"pic": picture(INPUT / "steps", k), **{x: t[x] for x in ("os", "task", "now", "said", "later")}}, ensure_ascii=False) + "\n") for k, t in enumerate(kept)]

# ---------- the builders ----------
LINE = re.compile(r"((click|double|right|show) \d{3}|drag \d{3} \d{3}|set \d{3} .+|scroll (up|down|left|right) \d+|scroll (top|bottom)|type .+|key \S+( \d+)?|window \w+|next .+|write|tell|look|wait)$")          # what words.rs in the app can read
def builders(rows):
    pools = collections.defaultdict(list); [pools[r["platform"]].append(r) for r in rows if r["text"] != "Delete"]; rng = random.Random(9); count = collections.Counter(); most = 0
    T, C = nx.next_tests(pools), nx.chain_tests(pools); assert T == nx.next_tests(pools) and C == nx.chain_tests(pools), "the tests are not the same every time"; secret = nx.test_words(pools)
    kinds = {"long": nx.chain_task, "windows": nx.windows_task, **{c: lambda rng, p, c=c: nx.lang_task(rng, p, c) for c in nx.LANGS}}
    for name, make in kinds.items():
        for _ in range(400):
            text, turns = make(rng, pools[rng.choice(sorted(pools))]); have = {l[:3] for l in text.split("\n")}
            for q, a in turns:
                count[name] += 1; most = max(most, a.count("\n") + 1); assert q and "{" not in q + a, (q, a); lines = a.split("\n"); assert all(LINE.match(l) for l in lines), (name, q, a)
                for l in lines:
                    if l.split()[0] in ("click", "double", "right", "show", "drag", "set"): assert set(re.findall(r"(?<= )\d{3}(?= |$)", l if l[0] != "s" or l[1] != "e" else l[:7])) <= have, (l, "is not on the list")
                    if l.startswith("next "): assert q.rstrip(" .。").endswith(l[5:].rstrip(" .。")), ("the rest is not in the person's own words", q, l); assert l is lines[-1]
                count["in the test too"] += q.strip().lower() in secret
    for k, *t in T: assert all(LINE.match(l) for l in t[2].split("\n")), t
    perfect = lambda c: iter([a for _, a in c["steps"]])
    for k, c in C: it = perfect(c); assert nx.run_chain(lambda text, said: next(it), c)[2] is None
    assert nx.run_chain(lambda text, said: "wait", C[0][1])[0] == 0 and right("next 点击下载。", "next 点击下载") and not right("next 点击下载", "next 点击上传") and right("next Click save", "next click save.")
    one = [r for r in rows if r["id"] == rows[0]["id"]]; why = collections.Counter()
    for k in range(60):
        for q, b, w in nx.hard_clicks(one, (1280, 800), random.Random(k)):
            why[w] += 1; ys = [20 + n * 120 for n in range(4)]
            if w == "order": o = [n for n in range(4) if nx.ORDER[n] in q][0]; assert b[1] == (ys[3 - o] if "bottom" in q else ys[o]), (q, b)
    assert why["order"] and why["beside"], why; g = nx.with_grid(Image.new("RGB", (640, 320), (20, 20, 20))).load(); assert g[64, 200][2] > 60 > g[40, 200][2] and g[300, 32][0] > 60
    print("builders:", dict(count), "| most lines in one answer:", most, "| hard to find:", dict(why), "|", len(T), "tests and", len(C), "whole tasks", flush=True)

# ---------- a toy that looks like the model from outside ----------
class Words:                                       # a tokenizer: 000-999 are one token each (not for the bigger model), everything else one letter
    bos_token = None if BIG else "<|startoftext|>"; to = {"<|im_end|>": 1, "<|vision_start|>": 2, "<|vision_end|>": 3, "<img>": 4, "<snd>": 5}; lock = threading.Lock(); cut = re.compile(r"<\|[a-z_]+\|>|" + ("" if BIG else r"\d{3}|") + r"(?s:.)")
    if not BIG: to.update({f"{n:03d}": 10 + n for n in range(1000)})
    def __call__(self, s, add_special_tokens=False):
        with self.lock: return {"input_ids": [self.to.setdefault(t, 1010 + len(self.to)) for t in self.cut.findall(s)]}
    def decode(self, t, skip_special_tokens=True): back = {v: k for k, v in self.to.items()}; return "".join(back.get(int(x), "?") for x in t)
def look(images, return_tensors): (im,) = images; w, h = im.width // 16, im.height // 16; return {"pixel_values": torch.rand(w * h, 3 * 2 * 256 if BIG else 768), "image_grid_thw": torch.tensor([[1, h, w]])}
def template(m, add_generation_prompt, tokenize): return Words.bos_token + "".join(f"<|im_start|>{x['role']}\n{x['content']}<|im_end|>\n" for x in m) + "<|im_start|>assistant\n<think></think>" if not BIG else ""
class Block(torch.nn.Module):
    def __init__(self, d): super().__init__(); self.q_proj, self.o_proj = torch.nn.Linear(d, d, bias=False), torch.nn.Linear(d, d, bias=False)
    def forward(self, x): return x + self.o_proj(torch.tanh(self.q_proj(x))).cumsum(-2) / 50
class Inside(torch.nn.Module):
    def __init__(self, d=32):
        super().__init__(); m = torch.nn.Module; self.language_model, self.vision_tower, self.multi_modal_projector = m(), m(), m(); self.language_model.embed = torch.nn.Embedding(4000, d); self.language_model.layers = torch.nn.ModuleList([Block(d) for _ in range(4)]); self.vision_tower.first = torch.nn.Linear(768, d); self.vision_tower.layers = torch.nn.ModuleList([Block(d)]); self.multi_modal_projector.linear_1, self.multi_modal_projector.linear_2 = torch.nn.Linear(d * 4, d), torch.nn.Linear(d, d)
    def forward(self, input_ids, pixel_values=None, image_grid_thw=None, use_cache=False, **_):
        x = self.language_model.embed(input_ids % 4000)
        if pixel_values is not None: v = self.vision_tower.first(pixel_values); v = self.multi_modal_projector.linear_2(self.multi_modal_projector.linear_1(v.reshape(-1, v.shape[-1] * 4))); m = input_ids == 4; assert int(m.sum()) == len(v), "picture tokens do not match the picture"; x = x.masked_scatter(m[..., None], v)
        for l in self.language_model.layers: x = l(x)
        return NS(last_hidden_state=x)
class Toy(torch.nn.Module):
    def __init__(self): super().__init__(); torch.manual_seed(0); self.model, self.lm_head, self.config = Inside(), torch.nn.Linear(32, 4000, bias=False), NS(image_token_id=4, audio_token_id=5)
    def gradient_checkpointing_enable(self, **_): pass
    def generate(self, input_ids, max_new_tokens, attention_mask=None, do_sample=False, generation_mode=None, **o):
        for _ in range(max_new_tokens): input_ids = torch.cat([input_ids, self.lm_head(self.model(input_ids, **o).last_hidden_state[:, -1:]).argmax(-1)], 1)
        return input_ids
def toy(*a, **k):
    if not BIG: return Toy()
    c = transformers.Qwen3VLConfig(text_config=dict(vocab_size=4000, hidden_size=32, intermediate_size=64, num_hidden_layers=2, num_attention_heads=2, num_key_value_heads=1, head_dim=16, max_position_embeddings=8000, rope_parameters={"rope_type": "default", "rope_theta": 10000.0, "mrope_section": [4, 2, 2]}),
        vision_config=dict(depth=2, hidden_size=32, intermediate_size=64, num_heads=2, out_hidden_size=32, patch_size=16, spatial_merge_size=2, temporal_patch_size=2, num_position_embeddings=256, deepstack_visual_indexes=[0]), image_token_id=4, vision_start_token_id=2, vision_end_token_id=3, video_token_id=6)
    torch.manual_seed(0); return transformers.Qwen3VLForConditionalGeneration(c)

def every(G):
    """Every kind of example many times, where a mistake is not skipped as in training, and the tests with someone who always answers right"""
    tok, say = G["tok"], {}
    for kind in ("picture", "steps", "list", "long", "lang", "windows"):
        n = none = longest = 0
        for k in range(120):
            x = G["KIND"][kind](k, random.Random(k))
            if x is None: none += 1; continue
            n += 1; longest = max(longest, x["input_ids"].shape[1]); lab = x["labels"][0]; text = tok.decode(lab[lab != -100]); assert text.count("<|im_end|>") >= 1 and x["center"].shape == x["labels"].shape == x["sigma"].shape == x["input_ids"].shape
            for a in text.split("<|im_end|>")[:-1]:
                if kind in ("picture", "steps"): assert all(re.match(r"((click|double|right|show) \d{3} \d{3}|drag( \d{3}){4}|scroll .+|type .+|key .+|next .+|window .+|write|tell|wait)$", l) for l in a.split("\n")), (kind, a)
        assert n > 100, (kind, n, none); say[kind] = f"{n} made, longest {longest}"
    print("examples:", say, flush=True); now = {}
    def right_place(img, q, most=None, grow=1.0, grid=False): return now["say"](img)
    G["act"] = right_place
    for name, items in G["PULLS"].items():
        for path, q, want, boxes in items: now["say"] = lambda img: want; assert G["pulled"](path, q, want, boxes) == (1, 1), (name, want, boxes); now["say"] = lambda img: "wait"; assert G["pulled"](path, q, want, boxes) == (0, 0)
    for name, items in G["TESTS"].items():
        for path, q, box in items: im = Image.open(path); x, y = (box[0] + box[2]) / 2, (box[1] + box[3]) / 2; now["say"] = lambda img: "click {:03d} {:03d}".format(int(1000 * x / im.width), int(1000 * y / im.height)) if img.size == im.size else "look"; assert G["hit"](path, q, box) == (1, 1), (name, q, box)
    print("the tests of pictures give full marks for right answers and none for wrong ones", flush=True)

if __name__ == "__main__":
    t = time.time(); sys.argv = sys.argv[:1]; torch.set_num_threads(2)
    if RANK == 0:
        assert not WORK.exists() or not any(WORK.iterdir()), "give an empty folder"; (WORK / "base").mkdir(parents=True); builders(screens()); people()
        from safetensors.torch import save_file
        save_file({k: v.contiguous().clone() for k, v in toy().state_dict().items()}, WORK / "base" / "model.safetensors", metadata={"format": "pt"}); (WORK / "ready").touch()
    while not (WORK / "ready").exists(): time.sleep(0.2)
    transformers.AutoProcessor.from_pretrained = lambda *a, **k: NS(tokenizer=Words(), image_processor=look, apply_chat_template=template); transformers.AutoConfig.from_pretrained = lambda *a, **k: None; transformers.AutoModelForMultimodalLM.from_config = toy
    own = {"INPUT": str(INPUT), "KEEP_MINUTES": 0.02, "START_FROM": None, "START_AT": 0, "WORKERS": 2, "NEED_VOICE": 0, "R": 4, "ALPHA": 4, "LONGEST": 9000, "ACCUM": 12, "MAX_TOKENS": 80, "RESUME": False, "LOOKS": [[80, 0.3, 80, True], [64, 0.4, 80]], **({"SAVE_MEMORY": False} if BIG else {})}
    os.environ.update(SWOOPLET_SMOKE=str(WORK), SWOOPLET=json.dumps(settings_of("omni" if OLD else "measure" if MEASURE else "next", own, "one" if BIG else "t4", BIG)))
    try: g = runpy.run_path(str(HERE / "omni_train.py"), run_name="__main__")
    except SystemExit as e: assert not e.code and (RANK or MEASURE), e
    if RANK == 0:
        res = json.loads((WORK / "out" / "scores_omni.json").read_text()); need = ["Drags, all of it", "Real drags, all of it", "Real long tasks on Windows, first action", "Clicks by people on Windows", "Chinese on a picture + close-up", "Hard to find: order", "Hard to find: beside", "Hard to find: very small", "whole tasks", "next by kind", "GroundCUA held-out, look 80, close-up 0.3 at 80, with grid"]
        if OLD: need = ["GroundCUA held-out", "typed by kind"]
        elif not MEASURE: screens(); every(g["score"].__globals__)
        missing = [k for k in need if k not in res]; assert not missing, ("not in the scores", missing, list(res)); print(f"DRY RUN PASSED in {time.time() - t:.0f} s", flush=True)
