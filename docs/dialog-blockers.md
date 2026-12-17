# Dialog / blocker handling — integration notes

Brain side is done (`app/brain/src/dialog.rs` + runner wiring in `run.rs`).
What remains for the surfaces:

## Option pills (desktop pill + iOS glass)
`Tell::choose(question, options) -> Option<usize>` is the contract.
Default (today): the runner maps options onto the existing confirm UI
(pill/iOS ask buttons + voice), one option at a time, and a typed/spoken
option name or number afterwards resumes the same task (`Brain::pending`).
Native implementation: override `choose` in `Popup` (desktop `main.rs`)
to show the options as tappable glass pills anchored to the pill, return
the tapped index; mirror on iOS over the phone channel (same payload:
question + option labels, reply = index). No brain changes needed.
Option labels are the on-screen labels (site language); the stop option
and questions follow the person's language (EN/AR/TR).

## What is automatic vs asked
Automatic, immediately, no asking: age gate (Enter/18+), cookie
(reject/essential first, accept if that loops or is all there is),
notification/permission deny, sign-in dismiss, popup close, region
confirm/remembered choice, update later, error retry/dismiss, nameless
modal affirmative/close in recovery only.
Asked with options: real region/language choice, permission the task
needs, update restart/install, payment step.
Reported, never done: captcha (never solved/clicked/bypassed),
password sign-in (never typed).
Always confirm: payment, delete, send, password, subscribe, transfer —
even inside an otherwise auto-cleared dialog.

## Verification / recovery
After every dialog click the screen is re-read; landing on a Terms/
Privacy page goes Back and picks the affirmative button instead
(legal links are informational by classifier, never "enter").
A dialog that survives its first answer gets the next answer
(reject -> accept), then Escape, then options. Target-not-found runs
the ladder: clear blocker -> retry -> browser keyboard -> settled
re-look (only if screen changed) -> Escape stray modal -> top strip ->
diagnosed stop with options. No bare "can't find".

## Memory
Every blocker logs `blocker -> action -> outcome` per site
(`MemoryKind::Site`, tags `[site, dialog, kind]`), e.g.
`On youtube, cookie dialog: clicked "Accept all" automatically -> cleared, continued the task`.
Region/language picks are remembered as a preference and reused.

## Known limits (need live proof)
- Detection reads the accessibility tree. Canvas/image-only dialogs and
  Chrome's own permission bubble may not appear there; those fall to the
  picture path + post-click legal-page verification, unproven live.
- Sequential-confirm fallback for >2 options is slow (30s timeout each);
  native `choose` pills fix that.
- Not yet tested on the real machine/browser; unit + fake-host
  integration tests only (`cargo test -p swooplet-brain`, 83 pass).
