from __future__ import annotations

import sys
from pathlib import Path

from helpers import run_node_assertions


def main() -> int:
    workspace = Path(sys.argv[1]).resolve()
    run_node_assertions(
        workspace / "schedule.ts",
        """
assert.deepEqual(mod.fieldBounds("dow"), [0, 6]);
assert.deepEqual(mod.fieldBounds("dom"), [1, 31]);

assert.deepEqual(mod.orderSlots([15, 2, 30, 2, 0]), [0, 2, 2, 15, 30]);
assert.deepEqual(mod.orderSlots([-3, 10, 1]), [-3, 1, 10]);

// Inclusive upper bound on step expansion and singletons.
assert.deepEqual(mod.expandStepRange(0, 10, 5), [0, 5, 10]);
assert.deepEqual(mod.expandStepRange(7, 7, 1), [7]);
assert.deepEqual(mod.expandFieldExpr("5", "minute"), [5]);
assert.deepEqual(mod.expandFieldExpr("10,2,0-6/3", "minute"), [0, 2, 3, 6, 10]);
assert.deepEqual(mod.expandFieldExpr("0-6/2", "dow"), [0, 2, 4, 6]);
assert.equal(mod.matchesSlot("1-5", "dow", 5), true);
assert.equal(mod.matchesSlot("1-5", "dow", 0), false);
""",
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
