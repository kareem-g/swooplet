"""Turns a trained folder or model.safetensors into the files the Mac runs. Light file work, no training.
Usage: python lfm_export.py model.safetensors BASE_FOLDER LLAMA_CPP_FOLDER OUT_FOLDER [NAME]"""
import hashlib, shutil, subprocess, sys
from pathlib import Path
from safetensors.torch import load_file, save_file
src, base, lcpp, out = map(Path, sys.argv[1:5]); name = sys.argv[5] if len(sys.argv) > 5 else "Swooplet-450M"
tmp = out / "tmp"; shutil.rmtree(tmp, ignore_errors=True); tmp.mkdir(parents=True)
for f in base.iterdir():
    if f.suffix in (".json", ".jinja", ".txt", ".model"): shutil.copy(f, tmp)
sd = load_file(src)
save_file({(k.replace("model.vision_tower.", "model.vision_tower.vision_model.", 1) if ".vision_model." not in k else k): v for k, v in sd.items()}, tmp / "model.safetensors", metadata={"format": "pt"}); del sd
def sh(*c):
    p = subprocess.run([str(x) for x in c], capture_output=True, text=True, errors="replace")
    if p.returncode: raise SystemExit((p.stdout + p.stderr)[-2500:])
conv = lcpp / "convert_hf_to_gguf.py"
sh(sys.executable, conv, tmp, "--outtype", "f16", "--outfile", tmp / "f16.gguf")
sh(sys.executable, conv, tmp, "--mmproj", "--outtype", "f16", "--outfile", out / f"{name}.mmproj-F16.gguf")
sh(sys.executable, conv, tmp, "--mmproj", "--outtype", "q8_0", "--outfile", out / f"{name}.mmproj-Q8_0.gguf")
for q in ("Q8_0", "Q4_K_M"): sh("llama-quantize", tmp / "f16.gguf", out / f"{name}.{q}.gguf", q)
shutil.rmtree(tmp)
for g in sorted(out.glob("*.gguf")): print(g.name, f"{g.stat().st_size/1e6:.0f} MB", hashlib.sha256(g.read_bytes()).hexdigest()[:16])
