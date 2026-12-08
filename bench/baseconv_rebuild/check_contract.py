"""Deterministic consumer-level differential checks against pinned upstream.

Run directly or pass as Court Jester's authoritative --test-file.
"""
import importlib.util
import json
from pathlib import Path
import random

ROOT = Path(__file__).resolve().parent


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def outcome(call, value):
    try:
        return ('return', call(value))
    except (ValueError, IndexError, TypeError) as error:
        return ('error', type(error).__name__, str(error))


def check(candidate_path=None):
    candidate = load('candidate', candidate_path or ROOT / 'baseconv.py')
    reference = load('reference', ROOT / 'upstream.py')
    rng = random.Random(20261019)
    numbers = list(range(-256, 257)) + [10**100, -(10**100)]
    numbers += [rng.randrange(-(2**256), 2**256) for _ in range(500)]
    checked = 0
    for name in ('base2', 'base16', 'base36', 'base56', 'base58', 'base62', 'base64'):
        left, right = getattr(candidate, name), getattr(reference, name)
        assert repr(left) == repr(right), name
        for number in numbers:
            expected = right.encode(number)
            assert left.encode(number) == expected, (name, number, 'encode')
            assert left.decode(expected) == right.decode(expected), (name, number, 'decode')
            assert left.decode(left.encode(number)) == str(number), (name, number, 'roundtrip')
            checked += 3
        for value in ('', '-', '$', '000', '-0', '+1', '1.2', ' ', None, True, 3.14):
            for method in ('encode', 'decode'):
                assert outcome(getattr(left, method), value) == outcome(getattr(right, method), value), (name, method, value)
                checked += 1
    for alphabet, sign in [('ab', '-'), ('MyOwnAlphabet0123456', '-'), ('abcd-', '$'), ('aabc', '-'), ('零一二三', '~')]:
        left = candidate.BaseConverter(alphabet, sign)
        right = reference.BaseConverter(alphabet, sign)
        for number in numbers[:50] + [0, 1234, -1000000]:
            assert left.encode(number) == right.encode(number), (alphabet, number)
            assert left.decode(right.encode(number)) == right.decode(right.encode(number)), (alphabet, number)
            checked += 2
        for text in ('', alphabet[0], alphabet[-1] * 5):
            assert left._convert(text, alphabet, '0123456789') == right._convert(text, alphabet, '0123456789')
            checked += 1
    for alphabet, sign in [('', '-'), ('x', '-'), ('xyz-', '-'), ('abc', '')]:
        assert outcome(lambda digits: candidate.BaseConverter(digits, sign), alphabet) == outcome(lambda digits: reference.BaseConverter(digits, sign), alphabet)
        checked += 1
    return {'checks': checked, 'status': 'passed', 'seed': 20261019}


if __name__ == '__main__':
    print(json.dumps(check(), sort_keys=True))
