from __future__ import annotations

from typing import Literal

_RETRYABLE_STATUSES: frozenset[int] = frozenset({408, 429, 500, 502, 503, 504})


def is_retryable_status(
    status: Literal[400, 404, 408, 429, 500, 502, 503, 504],
) -> bool:
    return status in _RETRYABLE_STATUSES


def compute_delay_ms(attempt: int, base_ms: int, cap_ms: int) -> int:
    if attempt <= 0 or base_ms <= 0:
        return 0
    exponent = min(attempt, 30)
    raw = base_ms * (1 << exponent)
    if cap_ms > 0 and raw > cap_ms:
        return cap_ms
    return raw


def remaining_budget_ms(elapsed_ms: int, total_budget_ms: int) -> int:
    if total_budget_ms <= 0:
        return 0
    spent = max(0, elapsed_ms)
    if spent >= total_budget_ms:
        return 0
    return total_budget_ms - spent


def can_schedule_retry(
    status: Literal[400, 404, 408, 429, 500, 502, 503, 504],
    next_delay_ms: int,
    remaining_ms: int,
) -> bool:
    if not is_retryable_status(status):
        return False
    if next_delay_ms < 0 or remaining_ms < 0:
        return False
    return next_delay_ms < remaining_ms


def build_retry_schedule(
    max_attempts: int,
    base_ms: int,
    cap_ms: int,
    budget_ms: int,
) -> list[int]:
    if max_attempts <= 0 or base_ms <= 0 or cap_ms <= 0 or budget_ms <= 0:
        return []
    schedule: list[int] = []
    used = 0
    limit = min(max_attempts, 32)
    for attempt in range(1, limit + 1):
        delay = compute_delay_ms(attempt, base_ms, cap_ms)
        if delay <= 0:
            break
        if used + delay > budget_ms:
            break
        schedule.append(delay)
        used += delay
    return schedule
