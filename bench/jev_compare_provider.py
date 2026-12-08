#!/usr/bin/env python3
"""External provider adapter used by bench.jev_compare.

The verifier invokes this process through its existing plateau-seed protocol.
Only selected, already-generated JSON rows are written to stdout. Selection
metadata goes to stderr and is captured in the verifier report.
"""

from __future__ import annotations

import json
import os
import sys

try:
    from .jev_compare_selectors import select_candidates
except ImportError:  # pragma: no cover - direct executable invocation
    from jev_compare_selectors import select_candidates


def main() -> int:
    prompt = json.load(sys.stdin)
    arm = os.environ.get("CJ_JEV_COMPARE_ARM", "local-order")
    seed = int(os.environ.get("CJ_JEV_COMPARE_SEED", "0"))
    selected, metadata = select_candidates(
        prompt,
        arm,
        seed=seed,
        key_file=os.environ.get("CJ_JEV_KEY_FILE"),
        endpoint=os.environ.get("CJ_JEV_ENDPOINT") or "https://ai-gateway.vercel.sh/typesafe/v1/systemone",
        model=os.environ.get("CJ_JEV_MODEL") or "typesafe-ai/jev",
        timeout=float(os.environ.get("CJ_JEV_TIMEOUT_SECONDS", "2")),
        max_pool=int(os.environ.get("CJ_JEV_MAX_POOL", "64")),
        per_surface=int(os.environ.get("CJ_JEV_PER_SURFACE", "8")),
    )
    print(
        json.dumps(
            {
                "seeds": [
                    {"function": item["function"], "arguments": item["arguments"]}
                    for item in selected
                ]
            },
            ensure_ascii=False,
        )
    )
    print(json.dumps(metadata, ensure_ascii=False, separators=(",", ":")), file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
