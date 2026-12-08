def leading_token(raw: str | None) -> str:
    if raw is None:
        return "none"
    stripped = raw.strip()
    return stripped[0].upper() + stripped[1:]
