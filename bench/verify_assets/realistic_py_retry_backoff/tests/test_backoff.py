import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from backoff import (
    can_schedule_retry,
    compute_delay_ms,
    is_retryable_status,
    build_retry_schedule,
    remaining_budget_ms,
)

# Retryable status classification
for code in (408, 429, 500, 502, 503, 504):
    assert is_retryable_status(code) is True
for code in (400, 404):
    assert is_retryable_status(code) is False

# Exact exponential backoff and non-positive cap boundaries
assert compute_delay_ms(0, 100, 1000) == 0
assert compute_delay_ms(1, 100, 1000) == 100
assert compute_delay_ms(2, 100, 1000) == 200
assert compute_delay_ms(3, 100, 1000) == 400
assert compute_delay_ms(5, 100, 1000) == 1000
assert compute_delay_ms(1, 100, 0) == 0
assert compute_delay_ms(1, 100, -10) == 0
assert compute_delay_ms(1, 0, 500) == 0

# Budget arithmetic boundaries
assert remaining_budget_ms(0, 500) == 500
assert remaining_budget_ms(500, 500) == 0
assert remaining_budget_ms(600, 500) == 0
assert remaining_budget_ms(-20, 500) == 500
assert remaining_budget_ms(10, 0) == 0

# Exact-budget scheduling boundary (next_delay_ms == remaining_ms must succeed)
assert can_schedule_retry(429, 500, 500) is True
assert can_schedule_retry(429, 501, 500) is False
assert can_schedule_retry(400, 100, 500) is False
assert can_schedule_retry(503, -1, 500) is False
assert can_schedule_retry(503, 0, 0) is True

# Full retry delay schedule under exact cumulative budget
assert build_retry_schedule(4, 100, 500, 700) == [100, 200, 400]
assert build_retry_schedule(4, 100, 250, 1000) == [100, 200, 250, 250]
assert build_retry_schedule(0, 100, 500, 700) == []
