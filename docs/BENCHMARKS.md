# Brain controller benchmarks and replay harness

This document describes the offline, deterministic harness for the Swooplet
Brain controller (`app/brain`). It measures generic controller behavior without
a desktop session or a real model.

## What is measured

Each scenario drives the real `Brain` controller (`Brain::new`, `Brain::run`)
through the public `Host`, `Tell`, and `Mind` types:

- **Model**: `Mind::Local(Model::new(port, ...))` pointed at a tiny in-process
  HTTP server bound to `127.0.0.1:0`. The server implements the llama-server
  endpoints used by `app/brain/src/net.rs` (`/props`, `/completion`, and
  `/v1/chat/completions`) with deterministic scripted responses. Requests are
  classified structurally: endpoint, streaming flag, `response_format` JSON
  schema property names, and multimodal prompt shape. No prompt wording is
  parsed and no network access is used.
- **Host**: `MockHost` implements `Host` with an in-memory `Screen`, action
  recording, optional row-click screen transitions, grid-shot counting, and no
  real input or screenshots.
- **Tell**: `MockTell` implements `Tell` and records `trace` events,
  `blocked`/`unblocked` calls, `done` callbacks, and status updates.

Reported metrics per scenario:

- scenario name and pass/fail (with failure reasons)
- outcome (`done`, `wait`, `stopped`, `failed`)
- action count (actions issued to `Host::act`)
- blocked and resume counts (`Tell::blocked` callbacks and accepted
  `resume_decision` trace events)
- model call count, total and broken down by structural role (`vision`,
  `action`, `decision`, `remaining`, `resume`, `question`, `choice_row`,
  `route_tool`, `visual`, `generic`)
- continuation and continuation-stop counts from controller trace events
- grid-annotated screenshot count
- wall time in milliseconds

Scripted scenarios:

| Scenario | Behavior exercised |
| --- | --- |
| `direct_native_action` | Observe → analyse → decision → native row action → completion check → done. |
| `multi_step_continuation` | Post-action completion schema reports a remaining part; the controller runs the next action on fresh perception and completes. |
| `interruption_block_resume` | Decision reports a blocking dialog; the controller stops before any action, preserves the task/options, then resumes when the person chooses an option and clicks its visible row. |
| `visual_grid_no_change` | Native `look` routes to the grid-grounded visual model; the scripted point click leaves the screen unchanged. The scenario requires a grid screenshot, bounded action attempts, an executed action, and a truthful `visual_action_done` trace with `screen_changed=false`. |
| `long_horizon_step_budget` | The completion model keeps reporting a new remaining part until the controller's bounded continuation/step limit stops the run cleanly with `continuation_stopped` (`too_many_steps`). |
| `completion_gating` | The completion schema reports an incomplete remainder that repeats already-seen work; the controller stops continuation via the repeat guard instead of looping or acting again. |

The current controller does not retry a grid-grounded visual action whose
screen did not change; the `visual_grid_no_change` scenario checks the
observable no-change trace and bounded execution rather than asserting a
particular retry/failure policy. Tighten that scenario if a retry or hard
failure policy is added.

## How to run

Run from the `app/` workspace directory:

```sh
cd app
CARGO_TARGET_DIR=/path/to/target cargo test -p swooplet-brain --quiet
CARGO_TARGET_DIR=/path/to/target cargo run -p swooplet-brain --example bench
```

Useful example options:

```sh
# machine-readable JSON
cargo run -p swooplet-brain --example bench -- --json

# byte-for-byte reproducible output for CI (normalizes wall_ms to 0.0)
cargo run -p swooplet-brain --example bench -- --json --deterministic

# list scenario names
cargo run -p swooplet-brain --example bench -- --list

# run selected scenarios
cargo run -p swooplet-brain --example bench -- direct_native_action completion_gating
```

The example exits non-zero if a scenario fails. The controller itself writes
`[act] ...` diagnostics to stderr on actions; the benchmark table/JSON is on
stdout. `--deterministic` only normalizes wall time; scenario checks, counts,
and JSON key ordering are already deterministic.

Integration tests live in `app/brain/tests/bench_harness.rs` with the shared
harness in `app/brain/tests/support/bench_harness.rs`; the runnable example is
`app/brain/examples/bench.rs`.

## Current deterministic baseline

Observed with the commands above (`--deterministic` JSON and the default table):

| Scenario | Result | Outcome | Actions | Blocked | Resumes | Model calls | Continuations | Stops | Grid shots |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `direct_native_action` | PASS | done | 1 | 0 | 0 | 6 | 0 | 0 | 0 |
| `multi_step_continuation` | PASS | done | 2 | 0 | 0 | 12 | 1 | 0 | 0 |
| `interruption_block_resume` | PASS | done | 2 | 1 | 1 | 9 | 1 | 0 | 0 |
| `visual_grid_no_change` | PASS | done | 1 | 0 | 0 | 5 | 0 | 0 | 1 |
| `long_horizon_step_budget` | PASS | failed | 49 | 0 | 0 | 294 | 48 | 1 | 0 |
| `completion_gating` | PASS | done | 2 | 0 | 0 | 12 | 1 | 1 | 0 |

Model calls by role for the baseline:

- `direct_native_action`: vision 2, decision 2, action 1, remaining 1
- `multi_step_continuation`: vision 4, decision 4, action 2, remaining 2
- `interruption_block_resume`: vision 3, decision 3, resume 1, action 1,
  remaining 1
- `visual_grid_no_change`: vision 1, decision 1, action 1, route_tool 1,
  visual 1
- `long_horizon_step_budget`: vision 98, decision 98, action 49, remaining 49
- `completion_gating`: vision 4, decision 4, action 2, remaining 2

Wall time is environment-dependent. In the reference run the offline scenarios
completed in milliseconds except `visual_grid_no_change`, which includes the
controller's fixed action/settle sleeps and took roughly 0.57 s. The
long-horizon scenario ran 49 action turns / 294 local model calls in roughly
0.23 s.

## How to add scenarios

1. Add a scripted scenario in `app/brain/tests/support/bench_harness.rs`
   following the existing `scenario_*` functions:
   - build a `Script` with per-role responses (`.vision_default(...)`,
     `.decision_default(...)`, `.action(...)`, `.remaining(...)`,
     `.resume(...)`, `.route_tool(...)`, `.visual_default(...)`, etc.);
   - create a `MockHost` with a generic `Screen` (`app`, `title`, `items` of
     `role`/`name`/`value`), optionally registering `after_row_click`
     transitions;
   - create a `MockTell`, construct `Brain::new(host, tell, Some(model.mind()))`,
     and call `brain.run(&Said::Text(...))`;
   - assert observable behavior with `Checks` (outcome, actions, trace events,
     model call counts, script errors).
2. Add the scenario function to `run_scenario` and `SCENARIO_NAMES` in the same
   file.
3. Add an integration test in `app/brain/tests/bench_harness.rs` pinning the
   baseline metrics that matter for the scenario.
4. Run the test command and the example command above; update this document's
   baseline table if intentionally changing controller behavior or scripted
   expectations.

Scenario inputs should stay generic: screens contain ordinary UI roles and
labels, scripts use model/schema responses rather than keyword tables or
site-specific flows, and no production code in `app/brain/src` is modified for
the harness.

## Extending to real desktop runs

The same `Brain::new(host, tell, Some(mind))` boundary accepts real
implementations:

1. **Real model**: use a running llama-server via `Mind::Local` (or a provider
   via `Mind::Provider`) instead of `FakeModel`. For replay, record model
   HTTP request/response pairs (or the JSONL trace from
   `SWOOPLET_TRACE_JSON`) and serve the recorded responses from a local proxy
   with the same `Script`-like ordering.
2. **Real host**: use the desktop/linux `Host` implementation with a controlled
   test application or VM. Keep the `Host` trace (`act`, frames, settle) to
   compare with mock interaction counts. Prefer a disposable user profile and
   explicit cleanup between runs.
3. **Metrics**: map real `Tell::trace` events and host timings into the same
   `ScenarioResult` fields so offline and live runs are comparable. Real runs
   add latency, screen-change timing, and network variance; keep deterministic
   checks on counts/outcomes and report live wall time separately.
4. **Safety**: real desktop runs should keep `Options::careful` enabled and
   avoid destructive actions unless a scenario explicitly tests the confirmation
   gate with a mock or isolated target.

## Real-desktop benchmark runner (Linux, opt-in)

The offline harness above stays deterministic and display-free. Alongside it,
`app/linux/examples/real_bench.rs` runs a generic real-desktop capability
benchmark through the real Linux host (`swooplet_linux::Linux`, the same host
used by the desktop app) with an optional local model endpoint. The pure CLI,
metric and rendering logic lives in `app/brain/src/real_bench.rs` so it is
tested without a desktop or model.

### Commands

Run from the `app/` workspace directory:

```sh
# safe default: print the plan and environment session gate; no GUI or model
CARGO_TARGET_DIR=/path/to/target \
  cargo run -p swooplet-linux --example real_bench -- --dry-run --json

# deterministic in-memory mock metrics; no display, network or model
CARGO_TARGET_DIR=/path/to/target \
  cargo run -p swooplet-linux --example real_bench -- --mock --json

# optional mock model-shape check (synthetic call counters, still no network)
CARGO_TARGET_DIR=/path/to/target \
  cargo run -p swooplet-linux --example real_bench -- --mock --model-port 8080 --json

# opt-in real desktop run (requires an X11 or Wayland desktop session)
CARGO_TARGET_DIR=/path/to/target \
  cargo run -p swooplet-linux --example real_bench -- --real --json

# real desktop run plus one read-only local model action request
CARGO_TARGET_DIR=/path/to/target \
  cargo run -p swooplet-linux --example real_bench -- --real --model-port 8080 --model-key "" --markdown

# select scenarios or list names
cargo run -p swooplet-linux --example real_bench -- --list
cargo run -p swooplet-linux --example real_bench -- --mock snapshot_timing local_model_probe
```

Environment fallbacks: `SWOOPLET_BENCH_MODEL_PORT`,
`SWOOPLET_BENCH_MODEL_KEY`, and `SWOOPLET_BENCH_SCRATCH_EDITOR` (or
`--scratch-editor PROGRAM` to pick a safe text editor for the scratch
document). `--json` and `--markdown` are mutually exclusive; `--dry-run`,
`--mock`, and `--real` are mutually exclusive; the safe default is
`--dry-run --markdown`.

### Safety notes

- **Opt-in GUI execution**: only `--real` touches the desktop. It first checks
  the environment for a Linux desktop session (`XDG_SESSION_TYPE`,
  `WAYLAND_DISPLAY`, `DISPLAY`). If no session is available it reports every
  scenario as `skipped` with the gate reason and exits successfully; it never
  fails tests for a missing display. `--dry-run` and `--mock` never call the
  Linux host or a model.
- **No model required**: without `--model-port` /
  `SWOOPLET_BENCH_MODEL_PORT`, `local_model_probe` is simply skipped. The
  model is only contacted in `--real` mode when configured.
- **Scratch-only editing**: `scratch_window_roundtrip` creates an isolated
  temporary directory and a generated temporary text file, launches a safe
  text editor found on `PATH` with that file, and refuses to type unless the
  front window title contains the unique temporary file stem. It types one
  generic marker, undoes it, scrolls, verifies screen-change evidence, and
  cleans up the temporary child/directory. It never saves over user files.
- **No destructive actions**: the runner never sends messages, purchases,
  deletes user data, enters passwords, or visits any website. It has no
  website or app workflow tables; scenario inputs are structural only.
- **Model probe is read-only**: when configured, `local_model_probe` asks the
  local endpoint for one action over the current numerical screen list and
  parses the answer, but never executes the returned action.
- **Wayland portals**: on Wayland the desktop may ask the person once for
  screenshot/input permission during an explicit `--real` run; X11 does not.
  Use `--dry-run` or `--mock` in CI/headless environments.
- **Permission/interruption dry-run**: `permission_interruption_dry_run` uses
  the structural guard, scoped grant store and progress ledger directly, with
  zero host actions, to verify confirmation gating and checkpoint resume.

### Scenarios

| Scenario | What it measures | Offline / no-model behavior |
| --- | --- | --- |
| `snapshot_timing` | AT-SPI `screen()` latency, screenshot latency, decodable frame and structural screen counts. | Mock host produces a valid PNG frame; real mode reports missing AT-SPI/screenshot clearly as a failure. |
| `scratch_window_roundtrip` | Safe scratch editor open, focus, type, undo and scroll; three before/after screen-change evidence checks; action and snapshot counts. | Mock host simulates state transitions; real mode skips if no safe text editor is found, otherwise fails clearly if the window, field, or screen change is missing. |
| `permission_interruption_dry_run` | Structural permission gate verdict, scoped grant isolation, and interruption checkpoint preserve/resume. | Passes without any host or desktop session; always zero actions and zero snapshots. |
| `local_model_probe` | Optional local model readiness plus one action request, call/failure/avg timing stats and action-parse validity. | Skipped when no endpoint is configured; `--mock --model-port` reports synthetic mock counters (no network). |

### Metric definitions

Each scenario emits JSON fields and the Markdown table columns:

- `wall_ms`: elapsed wall-clock time for that scenario in milliseconds
  (includes snapshots, actions, settles and cleanup). Report `wall_ms` is the
  overall runner wall time. No wall-time threshold is enforced.
- `action_count`: number of actions attempted through `BenchHost::act`
  (`Host::act` on Linux). Mock runs use the same counter.
- `screen_snapshot_count` / `shot_count`: number of AT-SPI screen reads and
  screenshot captures. `screen_latency_ms` and `shot_latency_ms` are the
  accumulated timings across those calls; `snapshot_latency_ms` is their sum
  (total snapshot latency for the scenario). In `snapshot_timing` a single
  screen+shot pair is taken, so its total is also the single-snapshot latency.
- `model_used`, `model_calls`, `model_failures`, `model_total_ms`,
  `model_avg_ms`: local model call statistics from `Model::metrics()` deltas
  for the probe (readiness call plus action request); all zero unless a model
  endpoint was configured/used. `local_model_probe` also records
  `valid_actions` as a note and fails when no known action parses.
- `screen_change_evidence`: list of before/after checks with `label`
  (`type`, `undo`, `scroll`), `checked`, `screen_changed` (pixel or structural
  change), `pixel_changed`, `structural_changed`, `changed_pixels`,
  `changed_fraction`, and SHA-256 `before_fingerprint` / `after_fingerprint`
  from `app/brain/src/perception.rs`. `changed_fraction` is changed pixels
  divided by total image pixels; `changed_pixels` uses the default structural
  diff threshold and is nonzero for small visible edits.
- `failures`: non-empty list of human-readable reasons when a non-skipped
  scenario fails; the runner exits non-zero if any scenario has failures.
- `skipped` / `skip_reason`: explicit non-failure capability gate (dry-run,
  headless session, no scratch editor, or no model endpoint).
- Top-level `session`: environment gate result (`available`, `kind`, `reason`);
  `schema` is `swooplet-real-bench-v1`.

### Baseline capability

`--mock --model-port 8080` reference counts (wall/snapshot timings are
environment-dependent and not fixed):

| Scenario | Status | Actions | Screens | Shots | Model calls | Evidence |
| --- | --- | ---: | ---: | ---: | ---: | --- |
| `snapshot_timing` | PASS | 0 | 1 | 1 | 0 | - |
| `scratch_window_roundtrip` | PASS | 4 | 5 | 5 | 0 | `type`, `undo`, `scroll` changed |
| `permission_interruption_dry_run` | PASS | 0 | 0 | 0 | 0 | - |
| `local_model_probe` | PASS | 0 | 1 | 0 | 2 (synthetic) | - |

Without a model endpoint, the mock report is 3 passed, 1 skipped
(`local_model_probe`). `--dry-run` reports 4 skipped, 0 actions, 0 snapshot
calls and 0 model calls regardless of session availability. On a real desktop,
`snapshot_timing` requires a working AT-SPI screen and screenshot path; the
scratch scenario passes when a safe text editor is available and exposes a
writable field, otherwise it skips clearly; the permission/interruption dry-run
passes without desktop access; and the model probe is skipped unless configured.
Run the real command locally to record host-specific wall/snapshot latency
baselines.

CI compile/dry-run is safe: `.github/workflows/app.yml` builds the Linux
examples and runs `real_bench --mock --json` and `real_bench --dry-run
--markdown` without a display or model.

## Drags and long tasks on a Mac

`app/desktop/mac_bench.py` says nine drags and eight tasks of four to eighteen
steps to the real app, and looks at the result itself: files on the disk, the
text of a file, and small pages served on `127.0.0.1` that report their own
state. It counts how many parts of a long task were done, and for drags on a
page how many moves came, the biggest one, how long it took, and whether the
button came up again.

```sh
python3 app/desktop/mac_bench.py            # lists the tasks, does nothing
python3 app/desktop/mac_bench.py --mock     # checks the set itself: no desktop, app or model
app/desktop/mac_app.sh                      # test build
python3 app/desktop/mac_bench.py --real --json before.json --label before
python3 app/desktop/mac_bench.py --compare before.json after.json
```

`--real` takes the mouse and the screen for some minutes. Choose tasks by
name or kind (`drag`, `long`). No real results are recorded here yet.
