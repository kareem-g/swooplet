# Notices

Swooplet's glass agent cursor, guide/highlight marks and pill/card
presentation were design-inspired by Freefall and MiniSkydive. Credit to
those projects for showing how an agent should make its actions visible:
a distinct cursor that is never the person's pointer, labels in the
person's language, and a highlight before acting.

No Freefall or MiniSkydive code, assets or branding are included in
Swooplet; the implementation here is original. Their names and marks
belong to their owners. If any part of this notice is inaccurate, it
will be corrected on request.

Long-task tracking and active screen viewing follow ideas and parts of the
design of NVIDIA NOCA, Apache-2.0, https://github.com/NVIDIA/NOCA: a model
never declares a task done by itself, each step leaves a short line in a
ledger (its outcome, what was in front, exact names and values), an action
whose outcome is not known is looked at before it is done again, and after a
failed step only the rest is planned again. The state-bound screen look,
cheap preflight before a visual click and zoom mapping in
`app/brain/src/view.rs` are an original Rust adaptation of NOCA's visual
adapter, visual preflight, coordinate transforms and zoom ideas. No NOCA
source files are included.

Parts of the Linux desktop backend follow NVIDIA NOCA, Apache-2.0, https://github.com/NVIDIA/NOCA.

Other components keep their own licences, listed in the README
"Thanks to" section and in LICENSE.md.
