from __future__ import annotations

import sys
from pathlib import Path

from helpers import run_node_assertions


def main() -> int:
    workspace = Path(sys.argv[1]).resolve()
    run_node_assertions(
        workspace / "subnet.ts",
        """
assert.equal(mod.scopeTag("loopback"), "LB");
assert.equal(mod.scopeTag("public"), "PUB");
assert.equal(mod.parseIpv4Int("0.0.0.0"), 0);
assert.equal(mod.parseIpv4Int("255.255.255.255"), 4294967295);
assert.equal(mod.parseIpv4Int("01.2.3.4"), -1);
assert.equal(mod.parseIpv4Int("256.0.0.1"), -1);
assert.equal(mod.prefixToMask(0), 0);
assert.equal(mod.prefixToMask(32), 0xffffffff);
assert.equal(mod.prefixToMask(33), 0);
assert.equal(mod.containsAddress("0.0.0.0", 0, "198.51.100.4"), true);
assert.equal(mod.containsAddress("10.0.0.1", 32, "10.0.0.1"), true);
assert.equal(mod.containsAddress("10.0.0.1", 32, "10.0.0.2"), false);
assert.deepEqual(mod.summarizeSubnet("bad", 24), { valid: false, networkInt: 0, hostCapacity: 0 });
assert.deepEqual(mod.summarizeSubnet("0.0.0.0", 0), { valid: true, networkInt: 0, hostCapacity: 4294967296 });
assert.deepEqual(mod.orderPrefixes([32, 0, 16]), [0, 16, 32]);
""",
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
