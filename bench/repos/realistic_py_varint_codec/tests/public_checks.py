import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from codec import (
    codec_version_tag,
    decode_uleb128,
    decode_zigzag,
    encode_uleb128,
    encode_zigzag,
    pack_delta_series,
    unpack_delta_series,
)

for value in (0, 1, 15, 63):
    assert decode_zigzag(encode_zigzag(value)) == value
    assert decode_uleb128(encode_uleb128(value)) == value

assert unpack_delta_series(pack_delta_series([0, 5, 12, 20])) == [0, 5, 12, 20]
assert codec_version_tag("v1") == "varint-v1"
print("public checks passed")
