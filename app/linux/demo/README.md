# Demo voice clips

`make_voice_clips.py` turns a script of demo utterances into spoken WAV clips
using Swooplet's local Kokoro worker (`kokoro_worker.py`, voice `af_heart`).
It keeps one worker process open for all utterances, supports composing short
phrases with silent pauses (for mid-sentence stop/change sequences), writes a
`manifest.json` with durations and per-segment timings, and can concatenate
clips with gaps. It uses only the Python standard library and does not need
ffmpeg; `ffprobe` is handy for checking the generated WAVs.

No generated audio is stored in the repo. Write clips to a temp or work folder
such as `/tmp/opencode/demo-voice-clips`.

## Runtime lookup

The tool drives the worker protocol used by `app/desktop/src/speak.rs`:
`TEXT_FILE<TAB>OUT_WAV` per line on stdin, `READY` when loaded, then
`OK <samples>` or `ERR <why>` per request.

By default it looks in Swooplet's platform app-data folder for
`classifiers/venv/bin/python`, `classifiers/kokoro_worker.py` and
`classifiers/kokoro/hf` (`Scripts/python.exe` on Windows). Override with:

| Flag | Environment | Default |
|---|---|---|
| `--runtime-root` | `SWOOPLET_KOKORO_ROOT` | platform app-data `app.swooplet.desktop/classifiers` |
| `--python` | `SWOOPLET_KOKORO_PYTHON` | `<runtime-root>/venv/bin/python` |
| `--worker` | `SWOOPLET_KOKORO_WORKER` | `<runtime-root>/kokoro_worker.py` |
| `--hf-home` | `SWOOPLET_KOKORO_HF` | `<runtime-root>/kokoro/hf` |

For a dev data directory, pass e.g.
`--runtime-root /path/to/app.swooplet.desktop/classifiers` (or export
`SWOOPLET_KOKORO_ROOT`). The installed Swooplet worker exposes `af_heart` only;
other `voice` values are rejected with a clear error. The runtime is opened
read-only (the worker is not modified or replaced).

## Synthesize clips

```bash
python3 app/linux/demo/make_voice_clips.py synth \
  app/linux/demo/demo_script.json \
  --out /tmp/opencode/demo-voice-clips \
  --split-segments
```

Useful flags:

- `--runtime-root DIR` (or `SWOOPLET_KOKORO_ROOT`) chooses the local runtime.
- `--pause SECONDS` sets the default for bare `[[pause]]` markers (0.25 s).
- `--split-segments` also writes each speech phrase to
  `<out>/segments/<id>-segNN.wav` and lists it in the manifest, useful for
  stopping/changing between phrases.
- `--startup-timeout` / `--request-timeout` (seconds, default 180).
- `--verbose` prints worker stderr at exit.

### JSON script schema

A JSON file can be a list of clips or `{"clips": [...]}` (also accepts
`utterances` / `lines`). Each clip has an `id` using letters, digits, `.`, `_`,
`-` (the output file is `<id>.wav`), optional `role` and `meta` fields, and
either `text` or `segments`:

```json
{
  "clips": [
    {
      "id": "long-horizon-task",
      "role": "human",
      "text": "Open the browser and go to Wikipedia, then search for the Eiffel Tower."
    },
    {
      "id": "mid-sentence-change",
      "segments": [
        { "text": "Open the browser and go to Wikipedia and...", "pause_after": 0.15 },
        { "text": "Actually, no. Open YouTube instead." }
      ]
    }
  ]
}
```

Segment forms:

- `{"text": "..."}` — speech; optional `pause_after` (seconds) and `voice`.
- `{"pause": 0.25}` — silence only (adjacent pauses are merged).
- A plain string segment is treated as `{"text": "..."}`.
- A top-level `pause_after` appends trailing silence to the clip.

Inline pause markers also work in `text` and text scripts:
`[[pause=0.2]]` inserts 0.2 s of silence, and bare `[[pause]]` uses
`--pause` (default 0.25 s). Text before/after markers is synthesized as
separate phrases and concatenated.

### Text script format

One utterance per line: `id<TAB>text`. Blank lines and lines starting with `#`
are ignored. Pause markers work here too:

```text
# id<TAB>utterance
long-task	Open the browser and go to Wikipedia and search for the Eiffel Tower.
mid-stop	Open the browser and go to Wikipedia [[pause=0.15]] Wait, stop. Cancel that.
```

Clips are written as 24 kHz mono 16-bit PCM WAV (the worker's format), with
per-clip composition rendered by the tool. `manifest.json` contains:

- top-level `voice`, `sample_rate`, `channels`, `sample_width_bytes`,
  `total_duration_s`;
- `clips`: each with `id`, relative `file`, `text`, `duration_s`, `frames`,
  `sample_rate`, `channels`, `sample_width_bytes`, `segments` (each with
  `kind` = `speech`/`pause`, `start_s`, `duration_s`, `end_s`, plus `text`,
  `voice`, and optional `file` for speech), and optional `role`/`meta`.

## Concatenate clips with pauses

The `concat` subcommand mixes manifest clips into one WAV with silence gaps
(pure Python, no ffmpeg):

```bash
python3 app/linux/demo/make_voice_clips.py concat \
  --manifest /tmp/opencode/demo-voice-clips/manifest.json \
  --out /tmp/opencode/demo-voice-clips/timeline.wav \
  --timeline "long-horizon-task:0.5,mid-sentence-stop:0.6,mid-sentence-change" \
  --gap 0.3
```

- `--timeline` is comma-separated clip ids; `id:seconds` sets an explicit gap
  after that clip. Without `--timeline`, all manifest clips are used in order.
- `--gap SECONDS` (default 0.3) is used between clips when no explicit gap is
  given. There is no trailing silence unless the last entry has `:seconds`.

## Demo script

`demo_script.json` contains three generic human utterances:

- `long-horizon-task`: a compound task (open a public site, search, scroll,
  open an article; then search a video site and play a first video).
- `mid-sentence-stop`: begins a request, pauses briefly, then says
  "Wait, stop. Cancel that."
- `mid-sentence-change`: begins the same request, pauses, then switches to a
  different instruction.

Each of the stop/change clips also yields its speech phrases as split segment
WAVs when `--split-segments` is used.
