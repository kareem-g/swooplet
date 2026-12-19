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
