from __future__ import annotations

import sys
from pathlib import Path

from helpers import load_python_module


def main() -> int:
    workspace = Path(sys.argv[1]).resolve()
    mod = load_python_module(workspace / "codec.py", "realistic_py_varint_codec")

    for value in (-100000, -16385, -1, 0, 1, 127, 128, 16384, 2**28):
        encoded = mod.encode_zigzag(value)
        assert encoded >= 0
        assert mod.decode_zigzag(encoded) == value

    assert mod.encode_zigzag(-1) == 1
    assert mod.encode_zigzag(-2) == 3

    for unsigned in (0, 1, 127, 128, 16383, 16384, 2097151, 2097152, (1 << 40) + 17):
        octets = mod.encode_uleb128(unsigned)
        assert mod.decode_uleb128(octets) == unsigned

    series = [10, -5, 25000, -30000, 0, 100000]
    packed = mod.pack_delta_series(series)
    assert mod.unpack_delta_series(packed) == series
    assert mod.unpack_delta_series(mod.pack_delta_series([])) == []

    for bad in ([], [0x80], [0x01, 0x02]):
        try:
            mod.decode_uleb128(bad)
        except ValueError:
            pass
        else:
            raise AssertionError(f"expected ValueError for {bad!r}")

    assert mod.codec_version_tag("v3") == "varint-v3"
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
