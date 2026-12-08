from __future__ import annotations

import sys
from pathlib import Path

from helpers import load_python_module


def main() -> int:
    workspace = Path(sys.argv[1]).resolve()
    mod = load_python_module(workspace / "ring_cache.py", "realistic_py_lru_cache")

    assert mod.eviction_priority("fifo") == 2
    assert mod.evict_overflow_count(-5, 10) == 0
    assert mod.evict_overflow_count(5, -2) == 5
    assert mod.compute_hit_ratio(0, 0) == 0.0
    assert mod.compute_hit_ratio(-10, -2) == 0.0
    assert mod.prune_expired_entries([[1, 50], [2, 50], [3, 51]], 50) == [[3, 51]]
    assert mod.trim_oldest_keys(["x", "y", "z"], 0) == []
    assert mod.trim_oldest_keys(["x", "y", "z"], -1) == []
    assert mod.merge_shard_totals([[-3, 4], [2, -1]]) == [2, 4]
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
