from typing import Literal


def format_code(code: Literal["", "   ", "ok"] | None) -> str:
    if code is None:
        return "missing"
    trimmed = code.strip()
    return trimmed[0].upper() + trimmed[1:]
