import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from ledger import (
    coverage_ratio,
    format_window_tag,
    gap_intervals,
    normalize_intervals,
    total_span_units,
)

assert normalize_intervals([[5, 10], [1, 3], [3, 6]]) == [[1, 10]]
assert total_span_units([[0, 4], [2, 6], [10, 12]]) == 8
assert gap_intervals([[2, 4], [6, 9]], 0, 10) == [[0, 2], [4, 6], [9, 10]]
assert abs(coverage_ratio([[0, 5], [5, 8]], 0, 10) - 0.8) < 1e-9
assert format_window_tag("sec", 0) == "s:00"
assert format_window_tag("min", 59) == "m:59"
assert format_window_tag("hour", 1) == "h:01"
print("public checks passed")
