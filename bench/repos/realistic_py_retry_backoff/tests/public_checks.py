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

assert is_retryable_status(429) is True
assert is_retryable_status(503) is True
assert is_retryable_status(400) is False
assert is_retryable_status(404) is False
assert remaining_budget_ms(250, 1000) == 750
assert can_schedule_retry(503, 100, 500) is True
assert can_schedule_retry(404, 100, 500) is False
assert compute_delay_ms(0, 100, 1000) == 0
assert len(build_retry_schedule(3, 100, 1000, 2000)) >= 1
print("public checks passed")
