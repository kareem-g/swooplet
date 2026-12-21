"""Builds the Kaggle notebooks. Nothing is started or uploaded here.
  python build_kaggle.py OUT.ipynb '{"TRAIN_MINUTES": 240}' [VERSION_ID ...]                      the older LFM trainer (lfm_train.py)
  python build_kaggle.py OUT.ipynb '{"TRAIN_MINUTES": 170}' VERSION_ID ... --round next           the all-in-one Swooplet with everything new (NEXT_ROUND.md)
  python build_kaggle.py OUT.ipynb '{}' VERSION_ID ... --round measure                            the same tests on the weights as they are, nothing is trained
  python build_kaggle.py OUT.ipynb '{"MAX_PICS": 60000}' --round steps                            real long tasks, drags and Windows (agentnet_steps.py), no graphics card
Add --gpu one for one A100, RTX 5090 or RTX PRO 6000 instead of the two T4s of Kaggle, and --big (with --round next or measure) for a bigger model on such a card.
VERSION_ID: the notebook versions whose output it needs: real clicks 383669844, spoken commands 383782700, and the real long tasks once the notebook of --round steps has run. The trained weights come from the public model page.
In Kaggle: new notebook > File > Import Notebook, accelerator "GPU T4 x2" (none for steps), internet on, then Save Version > Save & Run All."""
import argparse, json
from pathlib import Path
A = argparse.ArgumentParser(usage=__doc__); A.add_argument("out"); A.add_argument("settings"); A.add_argument("versions", nargs="*", type=int); A.add_argument("--round", default="lfm", choices=["lfm", "omni", "next", "measure", "steps"]); A.add_argument("--gpu", default="t4", choices=["t4", "one"]); A.add_argument("--big", action="store_true")
NEXT = {"START_FROM": "https://huggingface.co/kareemgameel/Swooplet-Omni-2B/resolve/main/swooplet_lora.safetensors", "START_AT": 60090, "LR": 1e-4, "LR_VISION": 5e-5, "SHARE": {"picture": 0.40, "steps": 0.15, "list": 0.11, "long": 0.08, "lang": 0.11, "windows": 0.03, "voice": 0.08, "keep": 0.04},
        "WINDOWS_SHARE": 0.55, "HARD": 3, "LANG_CLICKS": 0.12, "DRAGS": 2, "DRAG_SHARE": 0.35, "SMALL_LOOK": 0.75, "SMALLEST": 200, "PARTS": [0.2, 0.55], "GRID": 0.35, "LONGEST": 3000,
        "LOOKS": [[600, 0.3, 200, True], [300, 0.35, 200]]}
ONE = {"BF16": True, "ACCUM": 16, "SAVE_MEMORY": False, "WORKERS": 8, "OUT": "out", "INPUT": "input", "RESUME": True, "SAVE_MINUTES": 20}
# A bigger model has no ears: spoken commands stay with Swooplet-Omni-2B. The names of its layers and its licence are to be checked before the first run (NEXT_ROUND.md).
BIG = {"BASE": "mPLUG/GUI-Owl-1.5-4B-Instruct", "NAME": "Swooplet-Eyes-4B", "TARGET": r"model\.language_model\..*\.(q_proj|k_proj|v_proj|o_proj|gate_proj|up_proj|down_proj)$|model\.visual\..*\.(qkv|proj|linear_fc1|linear_fc2)$", "MAX_TOKENS": 1000, "SAVE_MEMORY": True, "NEED_VOICE": 0, "GGUF": False, "R": 32}
OMNI = ("lfm_data.py", "tool_data.py", "omni_data.py", "lang_data.py", "next_data.py", "omni_export.py", "omni_train.py")

def settings_of(kind, own, gpu="t4", big=False):
    s = {} if kind in ("lfm", "omni", "steps") else dict(NEXT)
    if gpu == "one" and kind != "steps": s.update(ONE)
    if big:
        assert gpu == "one", "--big needs --gpu one"; assert kind in ("next", "measure"), "--big is only for --round next or measure"; s.update(BIG); [s.pop(k, None) for k in ("START_FROM", "START_AT")]; s.update(LR=2e-4, LR_VISION=1e-4); s["SHARE"] = {**s["SHARE"], "voice": 0}
    if kind == "measure": s.update(TRAIN_MINUTES=0, EXPORT=False, LOOKS=[[600, 0.3, 200, True], [400, 0.3, 200], [300, 0.35, 200], [200, 0.4, 256], [300, 0.35, 200, True]]); s["SHARE"] = {**s["SHARE"], "keep": 0, "steps": 0}          # the real long tasks are tested when they are attached, but not needed
    share = {**s.get("SHARE", {}), **own.get("SHARE", {})}; return {**s, **own, **({"SHARE": share} if share else {})}
def notebook(kind, settings, versions=(), gpu="t4"):
    here = Path(__file__).parent; cpu = kind == "steps"
    code = lambda s: {"cell_type": "code", "execution_count": None, "metadata": {"trusted": True}, "outputs": [], "source": s.splitlines(True)}
    files = ("lfm_data.py", "lfm_train.py") if kind == "lfm" else ("agentnet_prep.py", "agentnet_steps.py") if cpu else OMNI; where = "/kaggle/working/" if gpu == "t4" else ""
    quiet = "causal_conv|Loading weights|c10d_logger|return func|Guessing device|unauthenticated" if kind == "lfm" else "Loading weights|c10d_logger|return func|Guessing device|unauthenticated|is part of|FutureWarning|warnings.warn|causal_mask|are deprecated"
    if cpu: run = "import os\nos.environ.update(" + ", ".join(f"{k}={str(v)!r}" for k, v in settings.items()) + ")\n!df -h /tmp /kaggle/working; nproc\n!cd /kaggle/working && python -u agentnet_steps.py /kaggle/working/steps\n!ls -la /kaggle/working/steps | head"
    else: run = f"""import os, subprocess, torch
print(subprocess.run("nvidia-smi -L; nproc; free -g | head -2; df -h /tmp {where or '.'}; find {settings.get('INPUT', '/kaggle/input')} -name '*.jsonl'", shell=True, capture_output=True, text=True).stdout)
n = torch.cuda.device_count(); assert n, "No GPU: choose GPU T4 x2 in the notebook settings"
!pip install -q transformers==5.27.1{'' if kind == 'lfm' else ' soundfile'} 2>&1 | tail -2
os.environ["SWOOPLET"] = r'''{json.dumps(settings)}'''
os.environ["OMP_NUM_THREADS"] = "1"
!cd {where or '.'} && torchrun --nproc_per_node {{n}} {files[-1]} 2>&1 | grep --line-buffered -vE "{quiet}"
!ls -la {settings.get('OUT', '/kaggle/working/out')}"""
    data = """import os, subprocess                                 # the prepared data, public, no login. On Kaggle itself these are attached as inputs instead
os.makedirs("input", exist_ok=True); os.environ["KAGGLEHUB_CACHE"] = os.path.abspath("input")
!pip install -q kagglehub pyarrow 2>&1 | tail -1
import kagglehub
for name in ("swooplet-data", "aswooplet-voice", "swooplet-steps"): print(name, kagglehub.notebook_output_download(f"kareemgameel/{name}"))"""
    kaggle = {**({} if cpu else {"accelerator": "nvidiaTeslaT4"}), "dataSources": [{"sourceType": "kernelVersion", "sourceId": v} for v in versions], "isGpuEnabled": not cpu, "isInternetEnabled": True, "language": "python", "sourceType": "notebook"}
    return {"cells": [code(f"%%writefile {where}{f}\n" + (here / f).read_text()) for f in files] + ([code(data)] if gpu == "one" and not cpu else []) + [code(run)],
            "metadata": {"kernelspec": {"display_name": "Python 3", "language": "python", "name": "python3"}, "language_info": {"name": "python"}, "kaggle": kaggle}, "nbformat": 4, "nbformat_minor": 4}

if __name__ == "__main__":
    a = A.parse_args(); own = json.loads(a.settings); s = settings_of(a.round, own, a.gpu, a.big); nb = notebook(a.round, s, a.versions, a.gpu)
    Path(a.out).write_text(json.dumps(nb, indent=1)); print("wrote", a.out, Path(a.out).stat().st_size, "bytes\nsettings", json.dumps(s))
