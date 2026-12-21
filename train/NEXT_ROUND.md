# Next training round (v0.2.5)

This is the plan for the next Swooplet training round. Nothing in this branch was trained, pushed to Kaggle or
downloaded here; the data builders and notebooks only make the run ready.

Current scores (held out): typed 94%, spoken 91%, ScreenSpot-v2 desktop 84%, GroundCUA 74% (~3 s per look on M1).

The round adds:

| New kind | What the model learns | Where it comes from | Training share (`NEXT.SHARE`) | Eval that reports it |
|---|---|---|---|---|
| Long multi-step tasks | First step now, then `next <the rest in the person's own words>`; typing/keys follow at once, other steps wait for a new screen | Real AgentNet trajectories (`agentnet_steps.py` -> `steps.jsonl`); generated chains from GroundCUA lists (`next_data.chain_task` / `whole_chain`) | `steps` 0.15, `long` 0.08 | `Real long tasks on Mac/Windows, first action` + `, all of it`; `whole tasks` (3/5/8 steps English, 4 steps Chinese); `next by kind` |
| Drags | `drag <x1> <y1> <x2> <y2>` for real drags and list items; new ways to say it | AgentNet `moveTo`/`dragTo` steps (`agentnet_steps.py`); `next_data.DRAG` / `drag_turn` on lists; `omni_train.drag_words` on GroundCUA pictures | covered by `steps`, `picture`, `list`, `windows`; `DRAGS=2`, `DRAG_SHARE=0.35` | `Drags, first action/all of it`; `Real drags, first action/all of it`; next kind `drag on a list` and `zh: drag` |
| Windows screens | Windows program list/taskbar, Windows keys and window actions, real Windows clicks/steps | AgentNet Windows pictures/steps; `next_data.windows_screen` / `windows_task` (Windows apps, taskbar, `WIN_KEYS`); real clicks in `Clicks by people on Windows` | covered by `windows` 0.03, `steps` 0.15, `picture` 0.40; real clicks use `WINDOWS_SHARE=0.55`, steps notebook `WINDOWS=0.6` | `Clicks by people on Windows`; `next by kind`: `Windows: open`, `Windows: keys`; real Windows tasks in `Real long tasks on Windows` |
| Native other languages (Chinese first) | Answer straight from the person's own words; no English translation on the way; `next` keeps their words; text after `type` stays in their language | Generated language tables in `lang_data.py` (`zh` first, then `es`, `fr`, `de`, `ar`), `next_data.lang_screen/lang_task/lang_turn`; also `LANG_CLICKS=0.12` on GroundCUA pictures | `lang` 0.11; language mix `zh` 0.60, `es` 0.12, `fr` 0.10, `de` 0.09, `ar` 0.09 | `Chinese on a picture` + `Chinese on a picture + close-up`; `next by kind`: `zh: click/open/show/type/fixed/look/drag/write/long/set` and `es`, `fr`, `de`, `ar`; `4 steps in Chinese` whole tasks |
| Harder screen-finding | Same-name things told apart by order/place/beside; very small targets; select-by-drag marks | GroundCUA held-out screens: `next_data.hard_clicks`, `small`, `ORDER/BESIDE/WHERE`; `HARD=3` per training picture; `GRID=0.35` training with app-drawn grid; `SMALL_LOOK=0.75` | `picture` 0.40 with `HARD=3`; `LANG_CLICKS=0.12`; `DRAGS=2` | `Hard to find: order`, `Hard to find: beside`, `Hard to find: place`, `Hard to find: very small` (first look + close-up) |
| Faster looking (fewer image tokens / crops) | Smaller first look or close-up still gives the point; tested on the app's grid | `omni_train.view` crops/close-ups, `SMALLEST=200`, `PARTS=[0.2,0.55]`, `GRID`; look options in `LOOKS` | In training: `SMALL_LOOK=0.75`, `SMALLEST=200`; final score sweeps `LOOKS` | `GroundCUA held-out, look <n>, close-up ...`, `ScreenSpot-v2 desktop, look ...`, `with grid` variants; `swooplet_test.py --screens --looks` reports seconds first look/close-up and accuracy |
| Bigger model variant (one RTX 5090 / RTX PRO 6000) | A vision-only 4B action model, no ears; spoken commands stay on Swooplet-Omni-2B | Same GroundCUA/AgentNet/Screen2AX/generated data with no voice share | `SHARE.voice=0`; `picture .40`, `steps .15`, `list .11`, `long .08`, `lang .11`, `windows .03`, `keep .04` | Same `score()` on Kaggle; GGUF/laptop test separately after export |

No word, phrase or language table is in product code; language tables live only in `train/lang_data.py`, and the model
decides every action. Phrasings in `*_TEST` and under `"test"` in `lang_data.py` are never used for training; the
`next_data.test_words` set is excluded from training samples.

## Data sources (already used; no downloads here)

- **GroundCUA** (`ServiceNow/GroundCUA`): screenshots and element rows used by `omni_train.py` for picture/list clicks,
  plus the new hard-to-find clicks, tiny targets, drag-on-list, Chinese picture clicks and language/hard tests on the
  held-out split (`sha256(id) % 25 == 0`). Held-out list used in `TESTS` and `PULLS`.
- **AgentNet** (`xlangai/AgentNet`, MIT):
  - `agentnet_prep.py` prepares real Mac/Windows clicks (`agentnet.jsonl` + `pics_*.bin`) from the 124 GB split zip.
  - New `agentnet_steps.py` reads `agentnet_win_mac_18k.jsonl` + `meta_data_merged.jsonl`, turns plain
    `pyautogui` calls into actions (`click`, `double`, `right`, `drag`, `type`, `key`, `scroll`), groups consecutive
    steps into `now` and `later`, and keeps up to `MAX_PICS=60000` pictures (about 10 GB, `WINDOWS=0.6`). Windows
    share is balanced in `pick()`; held-out split is `sha256(task_id) % 40 == 0`.
  - `agentnet_steps.py` runs in a free Kaggle CPU notebook (`--round steps`), not on the Mac and not in this build.
- **Screen2AX-Task** (`macpaw-research/Screen2AX-Task`, Apache-2.0): real Mac screenshots + commands loaded in
  `omni_train.load_mac`, held-out split `int(sha256,16) % 20 == 0`; still feeds `Mac clicks` and is available for
  further Mac data if wanted.
- **Generated commands** (`lfm_data.py`, `tool_data.py`, `omni_data.py`, `lang_data.py`, `next_data.py`,
  `voice_make.py`): typed/spoken commands, two-step commands, cut-off `wait`, long chains, drags, Windows keys,
  language phrasings, hard-to-find prompts, spreadsheets/sliders/windows and the wrong/skip examples. All test
  phrasings are separate.

Data builders can be run locally on tiny pools with `next_data.py POOLS.json` and
`next_data.py POOLS.json --tests OUT.json`.

## Training changes (`train/omni_train.py`)

- New kinds in `KIND` / `sample`: `steps`, `long`, `lang`, `windows` alongside existing `picture`, `list`, `voice`,
  `keep`.
- New settings in `NEXT` (defaults in `build_kaggle.py`): `START_FROM` = public LoRA URL on Hugging Face,
  `START_AT=60090`, `LR=1e-4`, `LR_VISION=5e-5`, `LONGEST=3000`, `HARD=3`, `LANG_CLICKS=0.12`, `DRAGS=2`,
  `DRAG_SHARE=0.35`, `WINDOWS_SHARE=0.55`, `SMALL_LOOK=0.75`, `SMALLEST=200`, `PARTS=[0.2,0.55]`, `GRID=0.35`.
  `LOOKS` for a normal new round is the two cheap settings needed for final reporting; `measure` uses five settings
  including the grid comparison.
- `omni_train.py` saves `out/next_tests.json` with all typed next tests and chains, so the exported model can be
  checked on a laptop with `swooplet_test.py --next ... --looks ...`.
- Export (`omni_export.py`) now handles models split over several `model*.safetensors` files and supports the
  bigger-model export path.

## Notebooks and run order

`build_kaggle.py` builds everything; `build_omni.py` is still the old first-round helper.

1. **Real long tasks, drags, Windows (CPU)** — run first in Kaggle as a CPU notebook (no accelerator):
   ```bash
   python3 train/build_kaggle.py train/kaggle/swooplet-steps.ipynb '{"MAX_PICS": 60000}' --round steps
   ```
   Import `swooplet-steps.ipynb` in Kaggle, accelerator "None", internet on, Save & Run All. Output is
   `/kaggle/working/steps` (`steps.jsonl` + `pics_*.bin`, about 10 GB). Save its version / get its version ID.
   `WINDOWS` defaults to `0.6` in `agentnet_steps.py`.
2. **Measure the round on the current weights (nothing trained)** — optional first check after steps is attached:
   ```bash
   python3 train/build_kaggle.py train/kaggle/swooplet-measure.ipynb '{}' \
       383669844 383782700 <STEPS_VERSION_ID> --round measure
   ```
   On Kaggle choose "GPU T4 x2", internet on, Save & Run All. It downloads the public LoRA, runs zero training and
   writes `scores_omni.json` with all old + new tests and the 5-way look sweep.
3. **Next round, all-in-one Swooplet Omni 2B** on Kaggle GPU T4 x2 (default NEXT `TRAIN_MINUTES=170`):
   ```bash
   python3 train/build_kaggle.py train/kaggle/swooplet-next.ipynb '{"TRAIN_MINUTES": 170}' \
       383669844 383782700 <STEPS_VERSION_ID> --round next
   ```
   Import, accelerator "GPU T4 x2", internet on, Save & Run All. It starts from the public
   `Swooplet-Omni-2B/swooplet_lora.safetensors`, trains the new mix, scores, and exports to `out/`.
   The checked-in `swooplet-next.ipynb` currently has the two old IDs because `swooplet-steps` has not run yet;
   rebuild it with `<STEPS_VERSION_ID>` as the third ID once the steps notebook has a version. Without it, the
   notebook asserts that `steps.jsonl` is missing (set `SHARE.steps` to 0 only for a temporary run that skips long tasks).
4. **One card (A100 / RTX 5090 / RTX PRO 6000)**:
   ```bash
   python3 train/build_kaggle.py OUT.ipynb '{"TRAIN_MINUTES": <minutes>}' \
       383669844 383782700 <STEPS_VERSION_ID> --round next --gpu one
   ```
   Uses `ONE`: BF16, `ACCUM=16`, `SAVE_MEMORY=false`, `WORKERS=8`, `OUT=out`, `INPUT=input`, `RESUME=true`,
   `SAVE_MINUTES=20`, and prepends the cell that downloads `swooplet-data`, `aswooplet-voice` and `swooplet-steps`
   outputs via `kagglehub` (no dataSources needed for public prepared data). Adjust `TRAIN_MINUTES` from the table
   below and from the first 10-step timing line.
5. **Bigger model on one card** (`--big` is only valid with `--round next`/`measure` and `--gpu one`):
   ```bash
   python3 train/build_kaggle.py OUT.ipynb '{"TRAIN_MINUTES": <minutes>}' \
       383669844 383782700 <STEPS_VERSION_ID> --round next --gpu one --big
   ```
   `BIG` sets `BASE="mPLUG/GUI-Owl-1.5-4B-Instruct"`, `NAME="Swooplet-Eyes-4B"`, a LoRA `TARGET` regex for
   `language_model.*` (q/k/v/o/gate/up/down projections) and `visual.*` (qkv/proj/linear_fc1/linear_fc2),
   `MAX_TOKENS=1000`, `SAVE_MEMORY=true`, `NEED_VOICE=0`, `GGUF=false`, `R=32`, `LR=2e-4`, `LR_VISION=1e-4`,
   and removes `START_FROM`/`START_AT` (fresh base model, no voice). Check the licence and the exact layer names,
   chat template, processor output and tokenizer number tokens on a short run before spending GPU hours; pin a
   `REV` commit in `BIG` if needed. It exports merged safetensors only (`GGUF=false`); quantize/convert to GGUF
   afterwards on a machine with llama.cpp.
6. **Laptop/app check after export**:
   ```bash
   python3 train/swooplet_test.py MODEL.gguf MMPROJ.gguf --tests tests.json --voice FOLDER \
       --screens FOLDER --next next_tests.json --looks 600:0.3:200,300:0.35:200:grid
   ```
   This reports `next` by kind, whole tasks, wrong examples and look speed; `--next` file comes from
   `omni_train.py` output. The 2B export includes GGUF/mmproj; the 4B export is merged safetensors until converted.

## Evaluation that reports each new kind

`omni_train.score()` writes `out/scores_omni.json` and prints:

- Old tests: `GroundCUA held-out`, `Named clicks`, `ScreenSpot-v2 desktop`, `Clicks by people on Mac`,
  `Clicks by people on Windows`, typed/spoken by kind, writing/questions.
- New tests: `Hard to find: order/beside/place/very small`, `Chinese on a picture`, `Drags`, `Real drags`,
  `Real long tasks on Mac/Windows` (each `, first action` and `, all of it`), `next` (overall + `next by kind`),
  `whole tasks` (done/total and screens before first mistake per 3/5/8-step English and 4-step Chinese chain).
- Look strategies: for every `LOOKS` row, accuracy and timing for first look and with close-up on `GroundCUA held-out`
  and `ScreenSpot-v2 desktop`, plus whether the app's grid is drawn.
- `misses`: up to 80 wrong examples with question/expected/got for quick review.

On the laptop `swooplet_test.py --next` repeats the next tests and chains against llama-server and reports
by-kind, whole tasks, seconds and wrong answers; `--screens --looks` tests the look settings and timing.
`next_tests.json` is written whenever the new kinds are enabled (including `measure`).

## GPU hours (T4 vs one A100 / 5090 / RTX PRO 6000)

Baseline: one NEXT training run is `TRAIN_MINUTES=170` on **2× T4** = 2.83 h wall × 2 cards = **5.67 T4-GPU-h**
(plus final scoring inside the same job). Card-hours below are GPU count × wall hours. One-card throughput
ratios are estimates based on BF16 training throughput and the existing settings (`ONE` keeps 16 screens/step
with `ACCUM=16`; a 2–3× faster card needs fewer minutes for the same number of screens, or keep 170 min to train
that much longer). Replace the estimates with the `s per screen` line from the first 10 steps of a short run.

| Part | 2× T4 (Kaggle default) | 1× A100 80GB | 1× RTX 5090 32GB | 1× RTX PRO 6000 |
|---|---|---|---|---|
| Steps/AgentNet data build (`--round steps`) | 0 GPU-h; ~1–3 h CPU wall, ~10 GB output | 0 GPU-h (CPU) | 0 GPU-h (CPU) | 0 GPU-h (CPU) |
| Next round 2B, one training run (same screens as 170 min on 2× T4) | 2.8 h wall, **5.7 T4-GPU-h** | ~1.2–1.4 h wall, **1.2–1.4 GPU-h** (assume ~2.0–2.4× total) | ~1.2–1.6 h wall, **1.2–1.6 GPU-h** (assume ~1.8–2.4× total) | ~1.0–1.3 h wall, **1.0–1.3 GPU-h** (assume ~2.2–2.8× total) |
| Measure-only / final tests (`--round measure`, no training) | ~15–45 min wall, **0.5–1.5 T4-GPU-h** | ~10–30 min, **0.2–0.5 GPU-h** | ~10–30 min, **0.2–0.5 GPU-h** | ~8–25 min, **0.15–0.4 GPU-h** |
| Recommended small-round budget: 2 training runs + 1 measure | ~6–7.5 h wall on T4 x2, **12–15 T4-GPU-h** | **3–4 A100-GPU-h** | **3–4.5 RTX 5090-GPU-h** | **2.5–3.5 PRO 6000-GPU-h** |
| Bigger 4B variant, one training run + built-in final score (matched to 2B run) | not planned with `--big`; if split over 2 T4, ~11–14 T4-GPU-h and likely slow | **2.4–3.0 A100-GPU-h** (~2.5–3.5 h wall) | **2.5–3.5 5090-GPU-h** (~3–4.5 h wall, 32 GB/`SAVE_MEMORY=true`) | **2.0–2.8 PRO 6000-GPU-h** (~2.5–3.5 h wall) |

If you leave `TRAIN_MINUTES=170` unchanged on one faster card, the wall time stays ~2.8 h and the cost is ~2.8
single-card GPU-hours, with roughly 2–2.4× more screens than the T4 x2 baseline (scale LR/exit readiness from the
final score; the schedule still has the same cosine over wall time). Kaggle CPU notebooks have no GPU-hour cost;
the 2× T4 quota is usually the limiting resource if a couple of runs are tried.

On the card OpenSkydive measured (one RTX 5090 / RTX PRO 6000 class), the current **Q8_0** Swooplet-Omni-2B is
**3.6 GB and 74.8 ms per look**. The smaller-look training (`SMALL_LOOK`/`SMALLEST`) and the grid comparison aim to
cut image tokens and keep that latency low; the 4B variant is a bigger eyes-only model for that card and its GGUF
size/latency must be measured after export.

## What was checked and what is still open

Checked on the Linux build machine without a GPU, torch or downloads:

- `python3 -m py_compile train/*.py` for all training scripts; all `train/kaggle/*.ipynb` parse and their code
  cells compile after masking `!`/`%` magics; every generated notebook matches `build_kaggle.py` output.
- Tiny synthetic dry run of the data half of `dry_run_next.py` (`screens()`, `people()`, `builders()`): generated
  long chains, Windows tasks and all five languages; checked every answer line against the app action grammar,
  no test phrasing appeared in training, `run_chain` with an oracle passed all 40 chains, `hard_clicks` produced
  order/beside/very-small cases, and `with_grid` drew the grid.
- `next_data.py` CLI on a synthetic pools file wrote deterministic tests/chains (`--tests`) and printed samples for
  long tasks, Windows and all languages.
- `agentnet_steps.py` `read_step`/`runs`/`pick` on synthetic steps: click+type+key merging, drags, right/double,
  hotkeys, repeated keys, scroll, waits and invalid-code skipping; `agentnet_prep.py` `describe`/`spread` on tiny
  fake pictures; Linux verify of `next_data` `with_grid` and `right()` on ASCII and Chinese `next` lines.
- Build variants: `build_kaggle.py` `--round lfm/omni/next/measure/steps`, `--gpu t4/one`, `--big` with
  `next`/`measure`; fixed `--big` with unsupported rounds so it now gives a clear assertion instead of `KeyError`.
- Regenerated `train/kaggle/swooplet-steps.ipynb` so the checked-in notebook matches `build_kaggle.py` (it had a
  stale `WINDOWS='0.6'` env entry).

Still to run on a machine that has torch + transformers 5.27.1 + safetensors (or Kaggle itself) before an actual run:

1. `python3 train/dry_run_next.py EMPTY_FOLDER` (and `--big`, `--old`, `--measure`) — this machine cannot install
   those frameworks and has no GPU/torch, so the model/trainer half of that smoke test is unrun here.
2. Run the `--round steps` notebook on Kaggle and capture its version ID; rebuild `swooplet-next.ipynb` and
   `swooplet-measure.ipynb` with that third ID.
3. For the 4B variant, confirm licence, pin `REV`, confirm `TARGET` matches the real layer names, confirm the
   processor/chat template/number tokens and memory fit with a short run; then convert the merged export for
   llama.cpp and benchmark latency.
4. Native-speaker review of the `zh` (then `es/fr/de/ar`) tables in `lang_data.py` before a long run;
   check test-vs-train wording separation stays zero (the builder asserts it locally).
5. After training: compare old scores (typed 94%, spoken 91%, ScreenSpot desktop 84%, GroundCUA 74%) and each new
   kind's held-out score and look timings; update this plan with measured step times and GPU-hours.
