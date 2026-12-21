"""The notebook of the all-in-one Swooplet as it was trained first. The next round: build_kaggle.py --round next.
Usage: python build_omni.py OUT.ipynb '{"TRAIN_MINUTES": 30}' VERSION_ID...   (ids of the notebook versions whose output it needs: real clicks, spoken commands)"""
import json, sys
from pathlib import Path
from build_kaggle import notebook, settings_of
out, settings = sys.argv[1:3]; nb = notebook("omni", settings_of("omni", json.loads(settings)), [int(v) for v in sys.argv[3:]])
Path(out).write_text(json.dumps(nb, indent=1)); print("wrote", out, Path(out).stat().st_size, "bytes")
