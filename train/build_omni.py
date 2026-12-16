"""Builds the Kaggle notebook that trains the all-in-one Swooplet on the two free T4 cards.
Usage: python build_omni.py OUT.ipynb '{"TRAIN_MINUTES": 30}' VERSION_ID...   (ids of the notebook versions whose output it needs: real clicks, spoken commands)"""
import json, sys
from pathlib import Path
here, (out, settings) = Path(__file__).parent, sys.argv[1:3]; json.loads(settings)
code = lambda s: {"cell_type": "code", "execution_count": None, "metadata": {"trusted": True}, "outputs": [], "source": s.splitlines(True)}
run = f"""import os, subprocess, torch
print(subprocess.run("nvidia-smi -L; nproc; free -g | head -2; df -h /tmp /kaggle/working; find /kaggle/input -name '*.jsonl'", shell=True, capture_output=True, text=True).stdout)
n = torch.cuda.device_count(); assert n, "No GPU: choose GPU T4 x2 in the notebook settings"
!pip install -q transformers==5.27.1 soundfile 2>&1 | tail -2
os.environ["SWOOPLET"] = '''{settings}'''
os.environ["OMP_NUM_THREADS"] = "1"
!cd /kaggle/working && torchrun --nproc_per_node {{n}} omni_train.py 2>&1 | grep --line-buffered -vE "Loading weights|c10d_logger|return func|Guessing device|unauthenticated|is part of|FutureWarning|warnings.warn|causal_mask|are deprecated"
!ls -la /kaggle/working/out"""
nb = {"cells": [code(f"%%writefile /kaggle/working/{f}\n" + (here / f).read_text()) for f in ("lfm_data.py", "tool_data.py", "omni_data.py", "omni_export.py", "omni_train.py")] + [code(run)],
      "metadata": {"kernelspec": {"display_name": "Python 3", "language": "python", "name": "python3"}, "language_info": {"name": "python"},
                   "kaggle": {"accelerator": "nvidiaTeslaT4", "dataSources": [{"sourceType": "kernelVersion", "sourceId": int(v)} for v in sys.argv[3:]], "isGpuEnabled": True, "isInternetEnabled": True, "language": "python", "sourceType": "notebook"}}, "nbformat": 4, "nbformat_minor": 4}
Path(out).write_text(json.dumps(nb, indent=1)); print("wrote", out, Path(out).stat().st_size, "bytes")
