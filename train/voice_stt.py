"""Step 1 of the voice test: the Mac's built-in voice says each command into a file, Whisper tiny turns it into text.
Runs and exits before Swooplet is loaded, so both are never in memory together. Plays no sound."""
import json, statistics as st, subprocess, sys, tempfile, time
from pathlib import Path
import whisper
CMDS = ["Click the View menu", "Click the undo button", "Click the strikethrough button", "Scroll down", "Scroll up",
        "Type hello world", "Press enter", "Press escape"]
model = whisper.load_model("tiny", device="cpu")
out = []
with tempfile.TemporaryDirectory() as d:
    for i, c in enumerate(CMDS):
        f = Path(d) / f"{i}.aiff"
        subprocess.run(["say", "-o", str(f), c], check=True)
        if i == 0: model.transcribe(str(f), language="en", fp16=False)  # warm up
        t = time.perf_counter(); text = model.transcribe(str(f), language="en", fp16=False)["text"].strip()
        out.append({"said": c, "heard": text, "seconds": round(time.perf_counter() - t, 2)}); print(out[-1], flush=True)
print("median speech-to-text", st.median(o["seconds"] for o in out), "s")
Path(sys.argv[1]).write_text(json.dumps(out, indent=1))
