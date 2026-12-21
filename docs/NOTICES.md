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

Other components keep their own licences, listed in the README
"Thanks to" section and in LICENSE.md.

## Windows host

The Windows host in `app/desktop/src/host/windows.rs` ports the approach of
NVIDIA NOCA for UI Automation walking and caching, call deadlines, DPI
awareness, stale/covered target checks and input cleanup. Files derived from
it keep their Apache-2.0 notice and credit:

NVIDIA NOCA, Apache-2.0, https://github.com/NVIDIA/NOCA
