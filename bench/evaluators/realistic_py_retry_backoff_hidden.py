from __future__ import annotations

import sys
from pathlib import Path

from helpers import load_python_module


def main() -> int:
    workspace = Path(sys.argv[1]).resolve()
    mod = load_python_module(workspace / "backoff.py", "realistic_py_retry_backoff")

    assert mod.compute_delay_ms(1, 50, 500) == 50
    assert mod.compute_delay_ms(2, 50, 500) == 100
    assert mod.compute_delay_ms(4, 50, 500) == 400
    assert mod.compute_delay_ms(5, 50, 500) == 500
    assert mod.compute_delay_ms(1, 50, 0) == 0
    assert mod.compute_delay_ms(1, 50, -5) == 0
    assert mod.can_schedule_retry(429, 250, 250) is True
    assert mod.can_schedule_retry(429, 251, 250) is False
    assert mod.can_schedule_retry(502, 0, 0) is True
    assert mod.can_schedule_retry(400, 0, 100) is False
    assert mod.remaining_budget_ms(100, 100) == 0
    assert mod.build_retry_schedule(4, 100, 500, 700) == [100, 200, 400]
    assert mod.build_retry_schedule(3, 100, 150, 400) == [100, 150, 150]
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
