from __future__ import annotations

from typing import Literal

_GRANULARITY_ORDER: tuple[str, ...] = ("sec", "min", "hour", "day")
_GRANULARITY_SUFFIXES: tuple[str, ...] = ("s", "m", "h")


def normalize_intervals(intervals: list[list[int]]) -> list[list[int]]:
    cleaned: list[list[int]] = []
    for item in intervals:
        if not isinstance(item, list) or len(item) != 2:
            continue
        start, end = item[0], item[1]
        if not isinstance(start, int) or not isinstance(end, int):
            continue
        if isinstance(start, bool) or isinstance(end, bool):
            continue
        if start > end:
            start, end = end, start
        cleaned.append([start, end])

    if not cleaned:
        return []

    cleaned.sort(key=lambda pair: (pair[0], pair[1]))
    merged: list[list[int]] = [cleaned[0][:]]
    for start, end in cleaned[1:]:
        last = merged[-1]
        if start <= last[1]:
            if end > last[1]:
                last[1] = end
        else:
            merged.append([start, end])
    return merged


def total_span_units(intervals: list[list[int]]) -> int:
    normalized = normalize_intervals(intervals)
    return sum(end - start for start, end in normalized)


def gap_intervals(
    intervals: list[list[int]],
    floor: int,
    ceiling: int,
) -> list[list[int]]:
    if ceiling <= floor:
        return []
    normalized = normalize_intervals(intervals)
    cursor = floor
    gaps: list[list[int]] = []
    for start, end in normalized:
        if end <= floor:
            continue
        if start >= ceiling:
            break
        clamped_start = max(start, floor)
        clamped_end = min(end, ceiling)
        if clamped_start > cursor:
            gaps.append([cursor, clamped_start])
        if clamped_end > cursor:
            cursor = clamped_end
    if cursor < ceiling:
        gaps.append([cursor, ceiling])
    return gaps


def coverage_ratio(
    intervals: list[list[int]],
    floor: int,
    ceiling: int,
) -> float:
    normalized = normalize_intervals(intervals)
    covered = sum(end - start for start, end in normalized)
    return covered / (ceiling - floor)


def format_window_tag(
    granularity: Literal["sec", "min", "hour", "day"],
    bucket_index: Literal[0, 1, 59, 60],
) -> str:
    position = _GRANULARITY_ORDER.index(granularity)
    suffix = _GRANULARITY_SUFFIXES[position]
    return f"{suffix}:{bucket_index:02d}"
