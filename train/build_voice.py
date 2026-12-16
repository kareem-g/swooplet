"""Builds the Kaggle notebook that makes the spoken commands (no graphics card needed). Usage: python build_voice.py OUT.ipynb"""
import json, sys
from pathlib import Path
here = Path(__file__).parent
code = lambda s: {"cell_type": "code", "execution_count": None, "metadata": {"trusted": True}, "outputs": [], "source": s.splitlines(True)}
run = """!pip install -q transformers==5.27.1 piper-tts==1.9.2 soundfile 2>&1 | tail -2
!nproc; free -g | head -2
# a tiny run first: if something is wrong it stops here within minutes
!cd /kaggle/working && VOICE='{"CLIPS": 60, "TESTS": 16, "MINUTES": 15, "OUT": "/tmp/quick"}' python voice_make.py 2>&1 | grep --line-buffered -vE "Warning|warn"; test -s /tmp/quick/voice.jsonl"""
full = """import os
assert os.path.getsize("/tmp/quick/voice.jsonl") > 1000, "the quick run failed"
!cd /kaggle/working && VOICE='{"CLIPS": 18000, "MINUTES": 200}' python voice_make.py 2>&1 | grep --line-buffered -vE "Warning|warn"
!ls -la /kaggle/working/voice"""
nb = {"cells": [code(f"%%writefile /kaggle/working/{f}\n" + (here / f).read_text()) for f in ("lfm_data.py", "tool_data.py", "omni_data.py", "voice_make.py")] + [code(run), code(full)],
      "metadata": {"kernelspec": {"display_name": "Python 3", "language": "python", "name": "python3"}, "language_info": {"name": "python"}, "kaggle": {"accelerator": "none", "dataSources": [], "isGpuEnabled": False, "isInternetEnabled": True, "language": "python", "sourceType": "notebook"}}, "nbformat": 4, "nbformat_minor": 4}
Path(sys.argv[1]).write_text(json.dumps(nb, indent=1)); print("wrote", sys.argv[1])
