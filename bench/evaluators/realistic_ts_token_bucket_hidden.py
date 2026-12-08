from __future__ import annotations

import sys
from pathlib import Path

from helpers import run_node_assertions


def main() -> int:
    workspace = Path(sys.argv[1]).resolve()
    run_node_assertions(
        workspace / "throttle.ts",
        """
assert.equal(mod.resolveModeRate("steady", 1), "STD:1.00");
assert.equal(mod.resolveModeRate("burst", 4), "BST:6.00");
assert.equal(mod.resolveModeRate("drain", 2), "DRN:1.00");
assert.equal(mod.resolveModeRate("halted", 1), "HLT:0.00");
assert.equal(mod.resolveModeRate("halted", 4), "HLT:0.00");

// Clock skew must not subtract tokens or move updatedAtMs backwards.
const skewed = mod.refillBucket(
  { tokens: 5, updatedAtMs: 5000 },
  { capacity: 10, refillPerSec: 4 },
  2000,
);
assert.equal(skewed.tokens, 5);
assert.equal(skewed.updatedAtMs, 5000);

// Zero refill rate with deficit must return finite sentinel (-1), not Infinity/NaN.
const stalled = mod.consumeBucket(
  { tokens: 1, updatedAtMs: 1000 },
  { capacity: 10, refillPerSec: 0 },
  4,
  2000,
);
assert.equal(stalled.allowed, false);
assert.equal(stalled.retryAfterMs, -1);

// Negative cost must be clamped to 0 and never mint extra tokens.
const negCost = mod.consumeBucket(
  { tokens: 3, updatedAtMs: 1000 },
  { capacity: 10, refillPerSec: 1 },
  -5,
  1000,
);
assert.equal(negCost.allowed, true);
assert.equal(negCost.nextState.tokens, 3);
""",
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
