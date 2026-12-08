# python-baseconv reconstruction experiment

This is a **source-informed reconstruction**, not a blind coding-agent trial,
clean-room implementation, or release-ready replacement package. The complete
single-module public runtime API of `python-baseconv==1.2.2` is reconstructed in
`baseconv.py`: `BaseConverter`, `decimal_digits`, constructor validation,
representation, `encode`, `decode`, seven alphabet constants, seven singleton
converters, and `__version__`. The `_convert` helper is also compatible on the
exercised inputs. Packaging and Python 2 compatibility are not reconstructed.

## Reference and licensing

- Upstream: <https://github.com/semente/python-baseconv>
- Distribution: <https://pypi.org/project/python-baseconv/1.2.2/>
- Exact sdist: <https://files.pythonhosted.org/packages/33/d0/9297d7d8dd74767b4d5560d834b30b2fff17d39987c23ed8656f476e0d9b/python-baseconv-1.2.2.tar.gz>
- Sdist SHA-256: `0539f8bd0464013b05ad62e0a1673f0ac9086c76b43ebf9f833053527cd9931b`.
- `upstream.py` is the unmodified reference from that distribution;
  `LICENSE.upstream` retains its Python Software Foundation License v2 notice.
- The reference implementation was read before reconstruction. The reconstruction
  uses an independent list/reverse output assembly rather than prepending each
  digit; it intentionally preserves externally visible conventions, including
  string-valued decode, base64's `$` sign, negative zero, and legacy exceptions.

## Reproduction

From the repository root:

```sh
env PATH="$HOME/.cargo/bin:$PATH" cargo +1.86.0 build --release --locked
python3 bench/baseconv_rebuild/check_contract.py
python3 bench/baseconv_rebuild/run_rebuild.py \
  --binary target/release/court-jester \
  --output bench/baseconv_rebuild/results.json
```

The runner copies all inputs into a fresh disposable directory, uses no external
symlinked dependencies, and records the binary and candidate hashes. It first
verifies the reconstruction without and with an authoritative contract. It then
**deliberately seeds** a zero-encoding bug in the disposable copy, verifies both
ways, restores the correct implementation, and reverifies. This is a reproducible
fault-injection/repair demonstration, not evidence of an organic model mistake.
No defect is left in `baseconv.py`.

`check_contract.py` checks all seven converters over -256 through 256, two
100-digit bounds, and 500 reproducible signed 256-bit random integers. It checks
exact encodings, string decodings, round trips, custom alphabets/signs, Unicode,
duplicate-digit legacy behavior, leading/negative zeros, invalid inputs and
constructor errors against the pinned reference. This is broader compatibility
evidence, not proof for arbitrary Python objects or malformed private-helper
alphabets. The contract is explicitly supplied; Court Jester did not infer it.

`results.json` contains the actual CLI reports, subprocess exit codes, elapsed
wall times, exact commands, and compatibility assertion count. Temporary command
paths identify the recorded run and are not durable replay workspaces; rerun the
script to reproduce. Setup/build time is outside the per-verification timing.
Ruff was unavailable in the recorded local run, so lint is advisory/unavailable,
not clean-lint evidence.

The cross-tool benchmark is separate: see
[baseconv comparison](../../docs/research/baseconv-comparison-2026-10-19.md).
