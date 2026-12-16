"""Builds the Kaggle notebook (no graphics card) that turns a trained part into the small laptop files. Usage: python build_export.py OUT.ipynb VERSION_ID   (the training notebook's version)"""
import json, sys
from pathlib import Path
here = Path(__file__).parent; code = lambda s: {"cell_type": "code", "execution_count": None, "metadata": {"trusted": True}, "outputs": [], "source": s.splitlines(True)}
run = """import glob
f = glob.glob("/kaggle/input/**/swooplet_lora.safetensors", recursive=True); print(f); assert len(f) == 1
!pip install -q transformers==5.27.1 2>&1 | tail -1
!cd /kaggle/working && python omni_export.py {f[0]} /kaggle/working/out 2>&1 | tail -40
!ls -la /kaggle/working/out; df -h /tmp /kaggle/working
assert glob.glob("/kaggle/working/out/*Q4_K_M.gguf"), "the export failed\""""
nb = {"cells": [code("%%writefile /kaggle/working/omni_export.py\n" + (here / "omni_export.py").read_text()), code(run)],
      "metadata": {"kernelspec": {"display_name": "Python 3", "language": "python", "name": "python3"}, "language_info": {"name": "python"}, "kaggle": {"accelerator": "none", "dataSources": [{"sourceType": "kernelVersion", "sourceId": int(sys.argv[2])}], "isGpuEnabled": False, "isInternetEnabled": True, "language": "python", "sourceType": "notebook"}}, "nbformat": 4, "nbformat_minor": 4}
Path(sys.argv[1]).write_text(json.dumps(nb, indent=1)); print("wrote", sys.argv[1])
