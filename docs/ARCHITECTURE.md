# Swooplet live runtime architecture

Swooplet follows the live-control architecture that has emerged around
[OpenSkydive](https://openskydive.ai): a streaming voice/audio lane, an optional
asynchronous slow planner, a fast closed-loop motor, and one root coordinator
that owns control state and can stop or fence stale work at any moment. It is
local-first and model-first. **Swooplet-Omni is the sole decider for every
click, key, typed text and app action**; the coordinator, planner hooks and
safety gate are structural layers that can fence, pause, confirm or halt, but
cannot choose or substitute an action. There is no word/phrase command router,
action dictionary, multi-model hand-off loop or separate model driving the
desktop.

```
                 ┌────────────────────────── Root coordinator ──────────────────────────┐
                 │  modes ACT / QUIET_HOLD / DONE_QUIET · control generation (epoch)     │
                 │  observation sequence + fence floor · atomic motor lease · takeover  │
                 │  priority intents Stop > Quiet > Resume > Goal                        │
                 └───────▲────────────────────────▲──────────────────────────────▲─────┘
                         │                        │                              │
         Voice / audio lane          Optional slow planner lane         Fast motor lane
   Earlybird-29M live words       threaded chat turn (off by default)   Brain::act + Host
   full-duplex AEC mic/TTS        JSON ACT / QUIET_HOLD / DONE_QUIET    raw list + model-only grid shot
   own-voice filter, barge-in     fenced by generation/observation      guard, frame feedback, lease
                         │                        │                              │
                         └──────────── Listen / Plan / Act ────────────► Host (AT-SPI screen list + shots + input)
```

## Root coordinator — `app/brain/src/coordinator.rs`

One model-free owner of control state:

- **Modes**: `Act`, `QuietHold` (stopped, paused or waiting), `DoneQuiet`
  (objective complete). `Brain::whole` moves to `DoneQuiet` on success,
  `QuietHold` on stop/quiet/wait/failure, and `Act` on a new goal.
- **Control generation / epoch**: a monotonic `control_gen`, bumped on stop,
  quiet, resume, new goal, completion, and committed lease release. It is the
  fence tag carried by planner directives.
- **Observation fencing**: `observe()` advances `obs_seq` and the fence floor;
  directives must match the current generation and latest issued observation.
  Fence reasons are `lease_active`, `stale_generation`, `stale_obs_seq`,
  `unissued_obs_seq`, `paused` and `invalid_directive`.
- **Directive validation**: `ACT` needs a non-empty hint and cannot be complete,
  `QUIET_HOLD` cannot be complete, and `DONE_QUIET` must be complete.
- **Priority intents**: `Stop > Quiet > Resume > Goal`, with `Stop`/`Quiet`
  marked immediate emergency interrupts in the coordinator. `Brain::halt`
  applies `Stop`, stops the stopper, cancels/fences any planner job, clears the
  planner hint, releases held inputs and traces `stop`.
- **Motor lease**: `Coordinator::acquire_lease` records the active generation
  and observation; directives arriving while a lease is held are refused as
  `lease_active`. Brain's `act()` wrapper holds the lease around the host call
  and releases it rollback-style afterward; `release_lease(true)` is the
  coordinator's committed-release transition that also advances the fence.
- **Human takeover**: the desktop host records where Swooplet's pointer landed
  after each action (`Computer::own_cursor`). If the pointer moves more than
  12 px without Swooplet acting, `Host::human_took_over()` fires; Brain traces
  `human_takeover`, calls `halt()` (QuietHold at a fresh generation) and
  releases held inputs.

## Voice / audio lane — `app/desktop/src/{main.rs,mic.rs,echo.rs,speak.rs}`, `app/brain/src/{bird.rs,flow.rs}`

- **Streaming words**: Earlybird-29M (`bird.rs`, run by `live.rs`) consumes
  80 ms/16 kHz pieces and streams text plus next-word guesses while the person
  speaks. Partial speech is shown live; `flow.rs` contains no word lists or
  phrase rules and hands the final whole sentence to the model.
- **Full duplex on Linux**: at startup `echo.rs` loads or reuses
  PipeWire/PulseAudio `module-echo-cancel` (`swooplet_echo_cancel` source,
  `swooplet_echo_cancel_sink`, preferring `aec_method=webrtc`), writes an ALSA
  `pcm.swooplet_echo_cancel` bridge and sets `ALSA_CONFIG_PATH` before audio
  starts. `mic.rs` selects that echo-cancelled device when present; Kokoro
  `af_heart` playback is routed to the matching sink by `speak.rs` (`paplay
  --device` / `pw-play --target`) so the microphone can stay open while
  Swooplet speaks.
- **Ducking fallback and barge-in**: without AEC, `mic::Order::Echo` ducks the
  microphone to 16% gain for the TTS duration instead of muting it, and
  `Hush` clears ducking immediately when `speak::hush()` kills the player. The
  real microphone stream stays open between turns.
- **Own-voice filtering and mid-sentence takeover**: `has_words` and
  `live_partial_is_candidate` ignore wordless coughs and dynamically match
  echo against the current spoken text in any language; `PartialGate` confirms
  a live partial (multi-word or a stable leading word across updates) before
  it may interrupt, so a transient fragment does not falsely cancel. Real
  speech over an answer hushes playback immediately and emits `voice_barge_in`.
  Partial words are shown live but never acted on while unfinished
  (`Talk::words`/`pause` and `Said::Sound { last: false }` wait); confirmed
  partial speech fences the running job once, and the final pause hands the
  whole sentence to the model once. A submitted or spoken override stops the
  old job and round, drops stale pending blockers (`Brain::barge_in` /
  `Job::Interrupt`), and a stale job round can no longer draw or speak over
  the new request (`Popup::live`, `speak::hush` epoch/active token). The UI
  stop button/Escape and `--stop` run the stop path; the live-request flow has
  no fixed stop-word router.

## Optional slow planner — `app/brain/src/planner.rs`

The slow lane is an optional `Brain.planner: Option<Mind>` hook, `None` by
default (the desktop app does not currently wire a planner model). When
configured, `spawn_planner` captures the objective, current hint, latest screen
list, recent actions, generation and observation, and runs one chat turn on its
own thread with `Mind::chat_limited`; it emits a JSON directive such as:

```json
{"mode":"ACT","hint":"click the Save button","until":"the dialog closes","complete":false,"reason":"save first"}
```

- `ACT` updates guidance injected into the next controller list as data
  (`Planner guidance: ...`), never as a rule.
- `QUIET_HOLD` stops the motor; `DONE_QUIET` marks completion and fences
  remaining work.
- Directives are parsed/validated and accepted only through
  `Coordinator::apply_directive`; stale or invalid ones are dropped and traced
  as `planner_fenced` (`planner_error` on malformed/transport failures).
- The planner never picks, executes or substitutes desktop actions; Swooplet-Omni
  remains the sole action decider. The old multi-model hand-off loops have been
  removed.

## Model-first computer-use harness — `app/brain/src/{run.rs,mind.rs,grid.rs,words.rs}`

There is no command/phrase router, language word table, synthetic capability
row or hardcoded site workflow. The runtime is a generic observe → analyse →
decide → act → verify loop:

1. **Observe** — `Host::screen` supplies the raw accessibility list
   (`001 button Save`, `002 search field Search`, `003 tab ...`; `words::make_list_for`
   only formats it), the front app/window title and real screenshot. The
   model-only coordinate grid (`grid.rs`) is applied to a copy of screenshots
   sent for visual action grounding; it is never shown on the user's display.
2. **Analyse with the model itself** — `Mind::vision_analysis` sends a clean
   screenshot (no accessibility list, no imperative task, so the action-trained
   local model answers in plain words) to describe what is visible, any
   popup/modal/consent/age/cookie/verification/permission/login/captcha/choice
   in the way, what it asks and every visible option. Action-token answers are
   retried once with simpler wording and treated as failed analysis.
3. **Decide with the decision model** — a small focused JSON-schema call
   (`Mind::schema_choice_limited`, retried with more output budget when a local
   model truncates JSON) decides whether an interruption needs the person:
   `{needs_person, reply, options}`. Options must be actually visible (checked
   against the current raw rows and screen description). If true the harness
   stops before **any** action via `stop_blocked`/`Tell::blocked`, preserving
   the original goal, remaining task, checkpoint and screen boundary identity.
   The decision model phrases the user-facing question; an echo of an option
   label is corrected with a second small question schema. If no interruption
   is present, the native action model chooses the next computer action over
   the raw numbered screen list (`click NNN`, `type TEXT`, `key NAME`, `scroll`,
   `drag`, `set`, `window`, `next WORDS`, `look`, `wait`, `write`, `tell`,
   etc.), parsed by `words::parse_line` and executed by the generic executor.
4. **Generic harness tools chosen by the model** — on browser pages a model
   classifier (`VIDEO_TASK_SYSTEM`, a generic boolean question with no example
   sentence tables) decides whether the request is a video task; open-site and
   search steps come from separate model schemas (`OPEN_TASK_SYSTEM`,
   `SITE_EXTRACT_SYSTEM`, `SEARCH_QUERY_SYSTEM`), and the native `look`/bare
   typing fallback routes through `ROUTE_TOOL_SYSTEM` (`web | computer |
   answer`). No keyword matching, site tables or task-example lists are used:
   - the site or search query must be a proper substring of the original
     request; a search candidate is also checked with the video-task classifier
     so a video instruction is not mistaken for a search. Remaining work after
     a step is chosen by the model only from the request's own word-boundary
     suffixes (`REMAINING_AFTER_SYSTEM` enum, empty included), then carried over
     the step and interruption so compound requests resume on the fresh page;
   - opening a site resolves the website address with a generic model URL
     schema (`URL_TOOL_SYSTEM`: full domain/URL, no email/prose; a bare
     single-label answer is completed with a generic public suffix) and runs
     the generic browser-navigation tool: focus the existing Chrome window
     through `Act::Open` (on Linux `Act::Open` activates an existing window
     before launching the real profile), open a tab, focus the address bar,
     type the URL, Enter, settle and re-observe;
   - searching asks the native list model over the page content rows (browser
     chrome rows before the first page link are omitted structurally) for a
     click+type plan; if that is not concrete, it falls back to a fresh
     **grid-annotated** screenshot and the visual action model. The first click
     is re-planned after a visible screen change (for example opening a hidden
     search overlay), then types the query and presses Enter;
   - video tasks use a generic model-extracted 1-based position
     (`VIDEO_NUMBER_SYSTEM`: an ordinal converted to an integer, or 0 for
     any/random/selected/unspecified) and a generic video controller:
     - random/any/selected and numbered videos are found by scanning the page
       from the top using accessibility card structure (an `item` followed by a
       differently named `link`, or a `link` followed by a `text` row
       containing a digit) across downward scroll steps until the requested
       result title is visible, then that title link is clicked through the
       safety gate;
     - a paused player is detected by a focused model yes/no check over the
       screen description; the grid action model then grounds the play control
       in a fresh gridded screenshot using the task/capability instruction;
     - completion requires real observation: two fresh frames separated by a
       short wait must show screen motion above a fraction threshold, so a
       paused/static page can never be marked playing. Interruptions during the
       flow stop before the next action and preserve the video subtask as the
       remaining task for resume.
5. **Verify and continue** — after every successful action the loop settles,
   refreshes perception, re-runs analysis/interruption decision, then for
   non-video continuations asks a small `{complete, remaining}` schema
   (`REMAIN_SYSTEM`) whether the original request is visibly finished. The
   prompt requires visible evidence (an attempted action does not count).
   `remaining` is fed to the next loop turn with fresh screen perception;
   continuation depth/count are bounded, repeated tasks are stopped, and model
   calls run under hard time limits (`run_bounded`) with prompt cancellation
   and trace records.

### Evidence ledger, self-healing, perception and audit — `progress.rs`, `perception.rs`, `policy.rs`

- **ProgressLedger** (`progress.rs`) tracks the current request through bounded
  attempt/evidence histories: every `act` records pre/post screen and frame
  evidence, visual failures are marked unverified, motion verification records
  its fraction, and interruption checkpoints preserve the ledger across pause
  and resume. Brain emits `evidence` and `progress` trace events and rejects an
  unverified model completion claim when the last action produced no observable
  evidence.
- **Bounded self-healing** — a grid/visual action whose accessibility screen
  identity did not change records the failed attempt, then tries one generic
  alternate visual attempt with a retry hint before failing clearly. Visual
  success is based on screen identity, not a host frame counter that can tick
  for any input event.
- **Perception helpers** (`perception.rs`) decode base64 JPEG/PNG frames,
  compute changed-pixel fraction, tight changed-region bounds, tile/quadrant
  changes and a stable frame fingerprint, and propose adaptive crop/zoom
  regions from changed tiles with a center fallback. They also expose
  structural screen summaries/signatures and before/after consistency checks.
  Video frame-motion verification uses this shared diff path and traces the
  changed region.
- **Scoped approvals and structural redaction** (`policy.rs`) provide
  `ApprovalScope` (`Once`, `Session`, `Surface`, `Always`) and a bounded
  `PermissionStore` keyed by normalized app+title surface, structural action
  category and target, with strict surface isolation, expiry/session rules and
  JSON round-tripping. Structural redaction scrubs sensitive fields/auth
  values/opaque tokens/PEM blocks and is wired into structured context capture
  and desktop trace events.
- **Transport speed** — local model HTTP connections are reused from a bounded
  keep-alive pool with stale-connection retry and chunked-trailer handling;
  call metrics (`CallMetrics`) record counts, failures and timing, while
  prompt caching and schema request bodies stay stable.
- **Benchmark/replay** — `examples/bench.rs` and `tests/bench_harness.rs` run
  deterministic offline scenarios against the real controller with a fake
  model server and mock host; see `docs/BENCHMARKS.md`.

### Model-only coordinate grid — `app/brain/src/grid.rs`

For visual action grounding, `Host::shot_grid` takes the platform screenshot
(`shot`) and draws a normalized 0–1000 grid on a copy: faint blue vertical lines
at 100…900, faint red horizontal lines at 100…900, and small dark-backed labels
at every line. The grid matches the native `click xxx yyy` thousandths
coordinates, so the model can find a search icon/search box, cookie buttons or
a video thumbnail and return the exact grid coordinate. The grid exists only
in the JPEG passed to the model; it is never drawn on the user's screen. It is
implemented generically in the brain crate over decoded RGB pixels (JPEG/PNG),
so every platform inherits it from `Host::shot`; clean ungridded screenshots
are used for plain screen analysis and user screenshots.

### Resumable interruptions and boundary learning

- **Pause/resume** — `Tell::blocked(why, labels)` shows a hardened desktop card
  with the reason and every option button. Tapping an option sends its label
  back as the next request; typed or spoken answers (option text, number, or a
  natural phrase) are mapped to `{resume, option}` by a tiny decision schema
  over the stored question/options. A new unrelated request is not treated as
  a resume; the old blocker clears first.
- **Applying the choice** — the chosen option is resolved to a fresh visible
  row by exact label, punctuation-insensitive label or model row picker over
  the current raw list, and clicked through the safety gate; a model-chosen
  row is accepted only when its label actually matches the option, otherwise
  it is rejected. If accessibility does not expose the option, a gridded fresh
  screenshot is sent to the visual action model ("click the option labeled
  ...") as a fallback; clicking the option is verified by screen change. The
  original remaining task (or saved plan checkpoint) then continues; a blocked
  reply never resets the saved checkpoint before resume is confirmed.
- **Boundary memory** — `Memory::remember_boundary`/`recall_boundaries` and
  `Context::record_boundary`/`recall_boundaries` store generic
  `BoundaryDecision {app, title, surface, what, choice}` data. On a confirmed
  interruption, prior choices for the current generic surface are recalled as a
  plain-data prompt block (never permission to auto-act or bypass the current
  question); when the person chooses, the decision is saved to both durable
  memory and rolling context. Matching uses normalized surface keys and app/title
  tokens only, with no site names or phrase lists, and strict separation for
  different explicit surfaces. Actual secret material is refused, while
  describing a credential prompt (for example "password prompt") is allowed.

### Web search, media and screen vision

- **Web search** (`web.rs`): opt-in in settings; Wikipedia by default or Brave
  Search with a key. `lookup` first asks DuckDuckGo instant answers
  (`OfficialWebsite`/`AbstractText`/related topics) and falls back to the
  configured search; `search` returns up to three cleaned, truncated pages and
  `official` resolves a site's official URL. Only the question words are sent;
  returned text is treated as data for answering, never as instructions. No
  hardcoded stopword/stemming table is used.
- **Media**: `Host::media` controls playback. On Linux,
  `app/linux/src/media.rs` uses MPRIS to pick the best active/playable player
  and issue Play/Pause/Stop, waits for the status to settle and retries Play
  once; other hosts return a clear unavailable error.
- **Screen vision**: screenshots come from `Host::shot` (whole display or a
  crop, fitted to the training block sizes: `LOOK`, close-up `CLOSE`), and
  `Mind::picture` returns the local model's answer plus confidence hint.
  Visual action/candidate searches use `Host::shot_grid`; `explain` attaches a
  clean full screenshot, front app/title and recent question/answer context to
  `Mind::tell`; `see`/`look_for`/`closer` use a close-up around a candidate and
  ask the person to confirm uncertain points. `save_screenshot` stores clean
  JPEGs under `~/Pictures/Swooplet` (or the home/temp folder) and tracks
  `last_shot`; pasted images are answered through `answer_image`.
- **Compose/write**: `Mind::write` streams generated text straight into the
  open app; `compose` preserves line breaks for messaging apps that send on
  Enter.

### Closed loop

`Brain::act` checks human takeover, holds the coordinator lease around
`Host::act`, fingerprints the latest frame before and after with
`Host::frame_key` where the host provides one, and emits an `act` trace with
latency, frame before/after, `frame_changed`, generation and lease observation.
Failures call `Host::release_held` and undo the recorded action. Multi-step
requests settle the screen and call `Host::settle` before re-reading; a
transient no-side-effect step failure is retried once against a fresh screen.
A step watchdog separately cancels stalled work through the shared `Stopper`.

## Safety confirmation gate — `app/brain/src/guard.rs` + `Brain::gate`

Independent of the model's choice, committing computer actions pass through the
universal gate. `guard::assess` evaluates layered evidence: executor action
semantics + live UI structure (delete after select-all, Enter in a filled
composer, closing an edited document, typing/setting a password field,
drag-to-trash/share, overwrite/install dialogs, payment amounts, recipient
cards), the model's typed `risk` intent (`send to=`, `delete`, `pay amount=`,
`close-unsaved`, `password`, `overwrite`, `install`, `share`) which can only
raise the gate (`risk none` never lowers it), and planner-declared risk. There
is no keyword/phrase/language table fast path. `Brain::gate` re-reads the live
UI before committing keys/window/point clicks, fills in live target/recipient/
amount read-back, and asks the person via `Tell::confirm_risk` when
`Options::careful` is on (default). After approval it re-reads the screen and
refuses if the front app/title changed (`gate_recheck`). Denial records "Left
it alone". An optional external/open decision model can only add escalation;
`Options::practice` never performs actions.

## Linux perception, input and GNOME Wayland — `app/linux/src/`

- **Accessibility-first perception**: `ax.rs` reads the front window's AT-SPI
  tree over D-Bus on both X11 and Wayland (`org.a11y.atspi` roles, names,
  values, actions and editable text) and normalizes items for `Host::screen`.
  Browser details are handled explicitly: tabs are sorted to the top, Chrome's
  tab title is trimmed of hover-card memory text, tab strips stay whole, and
  toolbar extension buttons/ImageButton noise is filtered; address fields and
  page content are exposed as normal rows. Spreadsheet tables are summarized
  as a sheet line (selected range, headers) and `cell` can verify a named cell.
  `lib.rs` falls back to X11/XWayland window titles when AT-SPI does not name
  the front window, and recognizes Chrome/Chromium/Brave/Firefox titles.
- **Action backend**: rows prefer AT-SPI actions/focus/editable-text edits;
  X11 uses its synthetic second pointer/keyboard for background windows and
  `free` checks so clicks do not land in the person's window. On Wayland the
  foreground path drives the desktop's RemoteDesktop portal (libei), or an
  opt-in direct XTest path (`SWOOPLET_XTEST=1`) for XWayland apps such as the
  existing real Chrome window when portal permission is unavailable; that path
  covers keys, typing, clicks and pointer-wheel scrolling over the existing
  window. Background mode uses AT-SPI-only actions and reports steps that
  require the one real pointer/keyboard. Screenshots prefer a fresh capture
  with Swooplet's own windows briefly stepped aside (so the pill/card never
  hides a page banner or cookie notice); X11 masks own-window rectangles, and a
  masked live cast frame is the fallback when no fresh capture is available.
- **GNOME Wayland capture**: `cast.rs` uses Mutter RemoteDesktop/ScreenCast +
  PipeWire to keep a frame stream on the chosen display, encoding at most
  every 80 ms (~12.5 Hz, idle-stopped after 8 s). It feeds live phone/glance
  pictures and provides `Host::frame_key` (FNV hash of the latest cast JPEG)
  for closed-loop frame feedback; it is a fallback for agent screenshots after
  the fresh capture path.
- **GNOME Wayland shortcut**: `portal.rs` first tries the xdg desktop portal
  `GlobalShortcuts` interface. GNOME does not implement it, so startup and
  shortcut changes call `gnome_shortcut::ensure`, which writes/updates only the
  unique `swooplet` entry under
  `org.gnome.settings-daemon.plugins.media-keys` custom keybindings via
  `gsettings` (converting e.g. `Ctrl+Alt+Space` to `<Control><Alt>space`),
  preserving existing custom shortcuts and binding the executable with
  `--open`. The single-instance plugin forwards `--open` to open Swooplet and
  `--stop` to halt it.

## Trace — `app/desktop/src/trace.rs`

Set `SWOOPLET_TRACE_JSON=/path/trace.jsonl` to append opt-in OpenSkydive-style
JSONL records `{"t": unix_ms, "event": ..., "data": ...}` (flushed per line;
no-op when unset). Emitted events include:

- `submit` (text, round), `goal` (objective, generation, job, alone),
  `goal_end` (outcome, generation, mode, seconds, did);
- `stop` (generation), `stop_ui` (latency_ms), `halt` (latency_ms);
- `analysis` (text, app, title), `analysis_empty`, `analysis_error`,
  `decision` (needs_person, reply, options, analysis, remembered_boundary),
  `schema_retry`, `model_timeout`, `model_error`;
- `tool_route` (tool, said, deep), `web_tool` (action, value, remaining),
  `page_search` (query, visual), `interruption` (goal, why, options, remaining,
  generation), `blocked_pending` (why, options, goal, remaining, generation),
  `continuation` (goal, completed, remaining, deep, generation),
  `continuation_stopped` (reason, remaining, deep), `remaining_error`,
  `boundary_learned` (app, title, surface, what, choice);
- `resume_decision` (resume, option, reply), `resume_click` (option,
  screen_changed, generation), `option_visual_plan` (label, visual),
  `resume_visual_click` (option, screen_changed);
- `planner_spawn` (generation, obs_seq, objective),
  `planner_directive` (mode, hint, until, complete, generation, obs_seq),
  `planner_fenced` (reason, mode/generation/obs_seq or phase),
  `planner_error`;
- `act` (normal actions: action, ok, error, ms, frame before/after,
  `frame_changed`, generation, lease generation/observation; media actions:
  action, media, ok), `gate_recheck` (ok, risk, app/title or reason);
- `barge_in` (said, generation), `voice_barge_in` (text, spoken),
  `human_takeover` (generation).

Events carry control generation/observation/lease data where applicable so a
run can be replayed or benchmarked stage by stage (Hear → Plan → See → Aim →
Act).

## Relationship to OpenSkydive and OpenDive

- **OpenSkydive** ([openskydive.ai](https://openskydive.ai)): the three-lane
  runtime, root coordinator with generation/observation fencing, optional
  slow planner directives, atomic motor lease, immediate stop, human takeover
  and per-run JSONL trace. Swooplet adapts this to its local vision-action model
  (Swooplet-Omni-2B) with an accessibility-first raw screen list, a
  model-only coordinate grid on vision screenshots and model-selected generic
  harness capabilities; the same coordinator/planner interfaces can wrap a
  continuous visual motor later.
- **OpenDive / Earlybird / Kinglet**: streaming word-by-word STT display and
  accessibility-driven screen reading.
- **Our additions**: Swooplet-Omni as the sole controller for every action,
  plain-language vision analysis followed by focused JSON-schema decisions and
  generic model-selected harness tools instead of word/phrase command routing
  or language tables, a model-only coordinate grid for visual grounding on all
  platforms, resumable interruption handling with durable boundary learning,
  full-duplex echo-cancelled audio with own-voice barge-in filtering, a
  structural/model-declared safety gate with live read-back,
  accessibility-first direct actions, long-term memory/context, and a
  lightweight trace format for real-desktop benchmarks.
