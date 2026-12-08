from __future__ import annotations

import sys
from pathlib import Path

from helpers import load_python_module


def main() -> int:
    workspace = Path(sys.argv[1]).resolve()
    mod = load_python_module(workspace / "ledger.py", "realistic_py_interval_ledger")

    assert mod.normalize_intervals([[8, 4], [1, 4], [10, 12]]) == [[1, 8], [10, 12]]
    assert mod.total_span_units([[1, 5], [3, 9]]) == 8
    assert mod.gap_intervals([[2, 6]], 0, 10) == [[0, 2], [6, 10]]
    assert mod.gap_intervals([[0, 10]], 5, 5) == []
    assert mod.gap_intervals([[0, 10]], 8, 2) == []

    # Boundary: degenerate or inverted window must not divide by zero or go negative.
    assert mod.coverage_ratio([[0, 5]], 5, 5) == 0.0
    assert mod.coverage_ratio([[0, 5]], 10, 2) == 0.0
    assert mod.coverage_ratio([], 0, 0) == 0.0

    # Boundary: intervals extending outside [floor, ceiling] must be clipped.
    assert abs(mod.coverage_ratio([[-20, 5], [8, 40]], 0, 10) - 0.7) < 1e-9
    assert abs(mod.coverage_ratio([[-50, 50]], 0, 10) - 1.0) < 1e-9
    assert mod.coverage_ratio([[20, 30]], 0, 10) == 0.0

    # Closed-domain granularity tags including "day".
    assert mod.format_window_tag("sec", 0) == "s:00"
    assert mod.format_window_tag("min", 59) == "m:59"
    assert mod.format_window_tag("hour", 1) == "h:01"
    assert mod.format_window_tag("day", 0) == "d:00"
    assert mod.format_window_tag("day", 60) == "d:60"
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
