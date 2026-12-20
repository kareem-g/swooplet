# Handover — Wayland parked, app registry / plans, fresh demo

**Date:** 2026-12-20
**Commit:** `4cc9b0f` — *Park Wayland capture and input, add app registry and plan layers*
**Repo:** `/home/kareem/swooplet-src` (branch `main`, pushed to `origin/main`)

## TL;DR

Wayland is now honestly parked: nothing tries to capture the screen or inject input there, and the app says so plainly. X11 is unchanged. The same commit also carries the brain/desktop work that was already in the worktree: a shared installed-app registry, intent/typing/search contracts, structured plans, and host implementations for macOS and Linux.

## What changed

### Wayland park (user-visible)

- One switch: `WAYLAND_PARKED: bool = true` and `WAYLAND_SOON: &str` in `app/linux/src/lib.rs`.
- Six doors are gated behind `WAYLAND_PARKED && wayland()`:
  `shot`, `picture_of`, `glance`, `glimpse`, `glimpse_live`, and the portal branch of `there()`.
  Each returns the single friendly sentence: *“Wayland support is coming soon. For full control today, please log in with an X11 session.”*
- Portal/cast code (`portal.rs`, `cast.rs`) stays in-tree but is unreachable.
- Pill: new `note` state, persistent until **OK**, shown once per start ~2 s after launch on Wayland. No picker, no raw portal errors.
- Settings → **System & permission check** (`#sec-check`): permanent section with live rows (display server, screen, input, eyes/voice/ears, talk key) and **Re-check** via the `system_check` command. Only rendered when the payload carries `check`; non-Linux hosts return Null.
- Talk-key honesty: `App.talk_key: AtomicBool` set by the `portal::shortcut` `ready` callback and the GNOME custom-shortcut fallback, so the row reflects reality.
- README: “Known limitations” now says Wayland capture/input is coming soon and points at the X11 session; stale claims fixed.
- Test: `app/linux/tests/parked.rs` — on a live Wayland session asserts all parked doors return `WAYLAND_SOON` and the glass stays plain; quietly no-ops elsewhere. `SWOOPLET_XTEST` must stay unset (it bypasses `there()`).

### Shared brain

- `brain/src/apps.rs` (new): installed-application registry contract — metadata-driven ranking, frecency, exact-name rules, typed decision questions; no app/alias tables in production code.
- `brain/src/intent.rs` (new): utterance intent, typing provenance (command vs dictation), focus identity, search-submit evidence; uncertain judgments stay on the review path.
- `brain/src/plan.rs` (new): structured goal plans — ordered subgoals, visible completion conditions (`until …`), `pending → active → done|failed|skip`, verification results.
- `decide.rs`: more typed questions and a `JuliaDecider`; `planner.rs`: slow planner lane fenced by control generation/observation sequence; `progress.rs`, `context.rs`, `words.rs`, `guard.rs`, `flow.rs`, `run.rs`: wiring and safety updates.

### Hosts and models

- `desktop/src/host/mac.rs`: bundle resolution, duplicate/variant ids, launch-path and zero-window relaunch handling, typing behavior.
- `linux/src/apps.rs`: same registry contract filled from system metadata.
- `desktop/src/local_models.rs`: Julia 1 / `laya` classifier path and Kokoro runtime prep with the **bf_emma** voice.
- `settings.rs`, `speak.rs`, `tts.py`, `tts_worker.py`, `phone.rs`: voice/classifier plumbing.

## Verification (last run)

```bash
cd /home/kareem/swooplet-src/app
PKG_CONFIG_PATH=/home/kareem/swooplet-ui-fix/pc cargo test -p swooplet-linux -p swooplet
```

- 45 + 20 tests pass, plus the parked regression test; 1 pre-existing ignored (MPRIS).
- Live check on this Wayland/GNOME box: pill note shown and dismissed, no portal picker, GNOME shortcut fallback works, Settings check section rendered (healthy + Wayland variants) via headless Chrome with the real UI files.
- Builds on this machine need `PKG_CONFIG_PATH=/home/kareem/swooplet-ui-fix/pc` (stub pkg-config files for the desktop crate).

## Open items

1. **GitHub issue not posted.** Draft: `/tmp/opencode/wayland-issue-draft.md` — title “Wayland support (coming soon)”, checklist, openSkydive reference (ThinkFlowLab/openSkydive, Apache-2.0, confirmed 2026-12-20). Needs approval before posting.
2. **Stop-chapter wording bug (demo).** In the stop take the pill summary says *“I did not open Safari. Nothing was stopped.”* while Safari is visibly open. Same script as approved; wording likely in the reply/stop path. Not investigated.
3. **Old demo still listed** below the new one on the tail-ipa page; hide on request.
4. **Re-enabling Wayland later** is not just flipping `WAYLAND_PARKED` — the portal/cast code was half-working; real support needs the portal capture/input path finished and tested per compositor.

## Artifacts

- **Demo (new):** `/home/kareem/tail-ipa/demos/swooplet-mac-julia-emma-1min-2026-12-20.mp4` — 59.5 s, 720×1280, 1.4 MB; listed in `/home/kareem/tail-ipa/server.py`; page at `http://192.168.1.8:4712/` (server pid in `/home/kareem/tail-ipa/server.pid`).
- **Build dir:** `/tmp/opencode/final-emma3/` (raw takes, scaled chapters, final cut).
- **Mac pipeline:** Tailscale `mesutcy@100.105.100.100`; Swooplet.app 0.2.3; `/tmp/opencode/record_mac2.sh`; Emma command wavs in `/tmp/voice-4/` (`action.wav`, `stop.wav`).
- **Issue draft:** `/tmp/opencode/wayland-issue-draft.md`.

## Environment notes

- This box is Ubuntu/GNOME **Wayland** (`XDG_SESSION_TYPE=wayland`); desktop crate is named `swooplet`.
- `gsettings` custom keybindings were left as `[]` after the smoke test.
- Demo server: restart with `cd /home/kareem/tail-ipa && exec python3 server.py`; avoid `pkill -f` patterns that match your own shell (use `pkill -x` or the pid file).
- Pre-existing warnings (cast.rs `Frame.seq`, brain unused fns, `main.rs` `pw`/`ph`) are unrelated to this work.
