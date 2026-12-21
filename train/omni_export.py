"""Puts the trained part back into LFM3-Omni-2B and makes the small files for laptops. Needs no graphics card, about 12 GB of disk in /tmp.
python omni_export.py LORA.safetensors OUT_FOLDER [--full]     (--full also keeps the whole model as safetensors, about 4.5 GB)"""
import gc, hashlib, json, os, shutil, subprocess, sys, torch
from pathlib import Path
from safetensors import safe_open
from safetensors.torch import load_file, save_file
BASE, REV, NAME = os.environ.get("BASE") or "LiquidAI/LFM3-Omni-2B", os.environ.get("REV", "8a1db8d1217a2d50931d2b2e65038c9b362e2a83") or None, os.environ.get("NAME") or "Swooplet-Omni-2B"
lora, OUT, WORK = Path(sys.argv[1]), Path(sys.argv[2]), Path(os.environ.get("WORK", "/tmp/swooplet")); OUT.mkdir(parents=True, exist_ok=True); WORK.mkdir(parents=True, exist_ok=True); base, D, lc = WORK / "base", WORK / NAME, WORK / "llama.cpp"
if not list(base.glob("model*.safetensors")):
    from huggingface_hub import snapshot_download
    snapshot_download(BASE, revision=REV, local_dir=base)
sd = load_file(lora)
with safe_open(lora, "pt") as f: k = float(f.metadata()["alpha_over_r"])
names = {n[:-2] for n in sd}; top = str(base); done = set(); files = sorted(f.name for f in base.glob("model*.safetensors"))          # bigger models come in several files
shutil.rmtree(D, ignore_errors=True); shutil.copytree(base, D, ignore=lambda d, fs: [f for f in fs if f in (".cache", ".git") or d == top and f in (*files, "README.md", ".gitattributes")])      # the voice part has its own model.safetensors in a folder: that one stays
for file in files:
    new = {}
    with safe_open(base / file, "pt") as f:
        for key in f.keys():
            t = f.get_tensor(key); n = key.removesuffix(".weight")
            if n in names: t = (t.float() + (sd[n + ".b"].float() @ sd[n + ".a"].float()) * k).to(torch.float16); assert torch.isfinite(t).all(), n; done.add(n)          # finer steps than the original bfloat16, so small changes are not rounded away
            new[key] = t.contiguous()
        meta = f.metadata()
    save_file(new, D / file, metadata=meta or {"format": "pt"}); del new; gc.collect()
assert done == names, ("trained parts without a place in the file", sorted(names - done)[:5]); print("merged", len(done), "layers into", D, flush=True); del sd; gc.collect()
def sh(c):
    p = subprocess.run(c, shell=True, capture_output=True, text=True, errors="replace")
    if p.returncode: raise RuntimeError((p.stdout + p.stderr)[-2500:])
if "--full" in sys.argv: shutil.copytree(D, OUT / NAME, dirs_exist_ok=True)
if "--no-gguf" not in sys.argv:
    sh(f"rm -rf {lc} && git clone -q --depth 1 --branch v1.2.0 https://github.com/ggml-org/llama.cpp {lc} && cmake -S {lc} -B {lc}/build -DLLAMA_CURL=OFF && cmake --build {lc}/build -j4 --target llama-quantize && {sys.executable} -m pip install -q {lc}/gguf-py")
    sh(f"{sys.executable} {lc}/convert_hf_to_gguf.py {D} --outtype f16 --outfile {WORK}/f16.gguf"); sh(f"{sys.executable} {lc}/convert_hf_to_gguf.py {D} --mmproj --outtype f16 --outfile {OUT}/{NAME}.mmproj-F16.gguf")
    for q in ("Q4_K_M", "Q8_0"): sh(f"{lc}/build/bin/llama-quantize {WORK}/f16.gguf {OUT}/{NAME}.{q}.gguf {q}")
    (WORK / "f16.gguf").unlink(missing_ok=True)
    for q in ("Q4_K_M", "Q8_0"): sh(f"{lc}/build/bin/llama-quantize {OUT}/{NAME}.mmproj-F16.gguf {OUT}/{NAME}.mmproj-{q}.gguf {q}")          # smaller eyes and ears (950 -> 292 or 507 MB)
for g in sorted(OUT.glob("*.gguf")): print(g.name, g.stat().st_size, hashlib.sha256(g.read_bytes()).hexdigest(), flush=True)
print("EXPORT DONE", flush=True)
