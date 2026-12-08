def encode_zigzag(value: int) -> int:
    if value >= 0:
        return value * 2
    return (-value * 2) - 1


def decode_zigzag(encoded: int) -> int:
    if encoded % 2 == 0:
        return encoded // 2
    return -((encoded + 1) // 2)
