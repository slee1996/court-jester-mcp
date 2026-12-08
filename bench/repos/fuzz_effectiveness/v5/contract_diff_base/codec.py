def encode_zigzag(value: int) -> int:
    if value >= 0:
        return value * 2
    return (-value * 2) - 1
