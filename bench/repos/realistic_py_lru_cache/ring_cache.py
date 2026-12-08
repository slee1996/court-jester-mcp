from __future__ import annotations

from typing import Literal

_EVICTION_PRIORITIES: dict[str, int] = {
    "lru": 1,
    "fifo": 2,
    "lfu": 3,
}


def eviction_priority(mode: Literal["lru", "fifo", "lfu"]) -> int:
    return _EVICTION_PRIORITIES[mode]


# court-jester-properties nonnegative
def evict_overflow_count(entry_count: int, capacity: int) -> int:
    safe_entries = max(0, entry_count)
    safe_capacity = max(0, capacity)
    if safe_entries <= safe_capacity:
        return 0
    return safe_entries - safe_capacity


# court-jester-properties sorted permutation
def sort_eviction_keys(keys: list[int]) -> list[int]:
    return sorted(keys)


def prune_expired_entries(
    entries: list[list[int]],
    now_ms: int,
) -> list[list[int]]:
    kept: list[list[int]] = []
    for item in entries:
        if not isinstance(item, list) or len(item) != 2:
            continue
        key, expires_at = item[0], item[1]
        if isinstance(key, bool) or isinstance(expires_at, bool):
            continue
        if not isinstance(key, int) or not isinstance(expires_at, int):
            continue
        if expires_at > now_ms:
            kept.append([key, expires_at])
    return kept


def compute_hit_ratio(hits: int, misses: int) -> float:
    safe_hits = max(0, hits)
    safe_misses = max(0, misses)
    total = safe_hits + safe_misses
    if total == 0:
        return 0.0
    return safe_hits / total


def trim_oldest_keys(keys: list[str], capacity: int) -> list[str]:
    if capacity <= 0:
        return []
    deduped: list[str] = []
    seen: set[str] = set()
    for key in keys:
        if key in seen:
            continue
        seen.add(key)
        deduped.append(key)
    if len(deduped) <= capacity:
        return deduped
    return deduped[-capacity:]


def merge_shard_totals(shards: list[list[int]]) -> list[int]:
    total_hits = 0
    total_misses = 0
    for shard in shards:
        if not isinstance(shard, list) or len(shard) != 2:
            continue
        hits, misses = shard[0], shard[1]
        if isinstance(hits, bool) or isinstance(misses, bool):
            continue
        if not isinstance(hits, int) or not isinstance(misses, int):
            continue
        total_hits += max(0, hits)
        total_misses += max(0, misses)
    return [total_hits, total_misses]
