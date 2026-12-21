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

The way Swooplet keeps track of long tasks follows ideas of NVIDIA NOCA
(https://github.com/NVIDIA/NOCA, Apache-2.0): a model never declares a task
done by itself, each step leaves a short line in a ledger (its outcome, what
was in front, exact names and values), an action whose outcome is not known
is looked at before it is done again, and after a failed step only the rest
is planned again. No NOCA code is included; the implementation here is
original.

Other components keep their own licences, listed in the README
"Thanks to" section and in LICENSE.md.
