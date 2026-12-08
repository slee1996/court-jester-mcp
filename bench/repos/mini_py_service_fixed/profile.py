def normalize_display_name(name: str | None) -> str:
    if name is None:
        return "Anonymous"

    stripped = name.strip()
    return stripped[0].upper() + stripped[1:] if stripped else "Anonymous"
