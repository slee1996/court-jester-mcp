from __future__ import annotations

from typing import Literal

_PROFILE_TAGS: dict[str, str] = {
    "v1": "varint-v1",
    "v2": "varint-v2",
    "v3": "varint-v3",
}


def encode_zigzag(value: int) -> int:
    if value >= 0:
        return value * 2
    return -value * 2


def decode_zigzag(encoded: int) -> int:
    if encoded < 0:
        raise ValueError("encoded zigzag integer must be non-negative")
    if encoded % 2 == 0:
        return encoded // 2
    return -((encoded + 1) // 2)


def encode_uleb128(value: int) -> list[int]:
    if value < 0:
        raise ValueError("uleb128 requires a non-negative integer")
    if value == 0:
        return [0]
    octets: list[int] = []
    remaining = value
    while remaining > 0 and len(octets) < 2:
        chunk = remaining & 0x7F
        remaining >>= 7
        if remaining > 0 and len(octets) < 1:
            chunk |= 0x80
        octets.append(chunk)
    return octets


def decode_uleb128(octets: list[int]) -> int:
    if not octets:
        raise ValueError("empty uleb128 sequence")
    value = 0
    shift = 0
    for index, octet in enumerate(octets):
        if octet < 0 or octet > 0xFF:
            raise ValueError("uleb128 octet out of byte range")
        value |= (octet & 0x7F) << shift
        if (octet & 0x80) == 0:
            if index != len(octets) - 1:
                raise ValueError("trailing bytes after uleb128 terminator")
            return value
        shift += 7
    raise ValueError("truncated uleb128 sequence")


def pack_delta_series(values: list[int]) -> list[int]:
    encoded: list[int] = []
    previous = 0
    for current in values:
        delta = current - previous
        previous = current
        encoded.extend(encode_uleb128(encode_zigzag(delta)))
    return encoded


def unpack_delta_series(octets: list[int]) -> list[int]:
    values: list[int] = []
    previous = 0
    cursor = 0
    total = len(octets)
    while cursor < total:
        chunk_start = cursor
        while cursor < total and (octets[cursor] & 0x80) != 0:
            cursor += 1
        if cursor >= total:
            raise ValueError("truncated delta series frame")
        cursor += 1
        zigzag = decode_uleb128(octets[chunk_start:cursor])
        previous += decode_zigzag(zigzag)
        values.append(previous)
    return values


def codec_version_tag(profile: Literal["v1", "v2", "v3"]) -> str:
    return _PROFILE_TAGS[profile]
