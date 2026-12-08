import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from ring_cache import (
    compute_hit_ratio,
    evict_overflow_count,
    eviction_priority,
    merge_shard_totals,
    prune_expired_entries,
    sort_eviction_keys,
    trim_oldest_keys,
)

assert eviction_priority("lru") == 1
assert eviction_priority("lfu") == 3
assert evict_overflow_count(12, 10) == 2
assert sort_eviction_keys([4, 1, 3, 1]) == [1, 1, 3, 4]
assert prune_expired_entries([[1, 100], [2, 250]], 150) == [[2, 250]]
assert abs(compute_hit_ratio(3, 1) - 0.75) < 1e-9
assert trim_oldest_keys(["a", "b", "c", "b"], 2) == ["b", "c"]
assert merge_shard_totals([[3, 1], [2, 4]]) == [5, 5]
print("public checks passed")
