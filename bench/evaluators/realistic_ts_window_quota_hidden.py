from __future__ import annotations

import sys
from pathlib import Path

from helpers import run_node_assertions


def main() -> int:
    workspace = Path(sys.argv[1]).resolve()
    run_node_assertions(
        workspace / "quota.ts",
        """
assert.deepEqual(mod.pruneWindow([1000, 1001, 2000, 2001], 2000, 1000), [1001, 2000]);
assert.equal(mod.availableAllowance([1000, 1500], 2000, 1000, 2), 1);
assert.equal(mod.classifyPressure(0, 0), "saturated");
assert.equal(mod.classifyPressure(0, -1), "saturated");
assert.equal(mod.classifyPressure(3, 4), "elevated");
assert.equal(mod.classifyPressure(4, 4), "saturated");
assert.equal(mod.classifyPressure(0, 4), "idle");
const decision = mod.evaluateGrant([1000, 1500], 2000, 1000, 4, 2);
assert.equal(decision.granted, true);
assert.equal(decision.remaining, 1);
assert.equal(decision.band, "elevated");
const zeroLimit = mod.evaluateGrant([], 2000, 1000, 0, 0);
assert.equal(zeroLimit.granted, false);
assert.equal(zeroLimit.band, "saturated");
""",
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
