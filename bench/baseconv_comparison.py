#!/usr/bin/env python3
"""Reproducible python-baseconv semantic benchmark; not a speed leaderboard.

Prepare: python baseconv_comparison.py prepare --workspace DIR
Run: python baseconv_comparison.py run --workspace DIR --cj /absolute/court-jester
Requires hypothesis, atheris and ruff in the interpreter environment.
"""
import argparse
import hashlib
import importlib.metadata
import importlib.util
import json
import os
from pathlib import Path
import platform
import random
import subprocess
import sys
import tarfile
import time
import urllib.request

URL = 'https://files.pythonhosted.org/packages/33/d0/9297d7d8dd74767b4d5560d834b30b2fff17d39987c23ed8656f476e0d9b/python-baseconv-1.2.2.tar.gz'
SDIST_SHA = '0539f8bd0464013b05ad62e0a1673f0ac9086c76b43ebf9f833053527cd9931b'
ALPHABETS = ['01', '0123456789ABCDEF', '0123456789abcdefghijklmnopqrstuvwxyz',
             '23456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnpqrstuvwxyz',
             '123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz',
             '0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz',
             '0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz-_']
NAMES = ['base2', 'base16', 'base36', 'base56', 'base58', 'base62', 'base64']
MUTATIONS = {
    'clean': None,
    'zero_digit': ("res = to_digits[0]", "res = to_digits[-1]"),
    'encode_sign': ("return self.sign + value", "return value"),
    'decode_sign': ("return '-' + value", "return value"),
    'precision_loss': ("x = int(x // len(to_digits))", "x = int(float(x) // len(to_digits))"),
    'decode_type': ("        if neg:\n            return '-' + value\n        return value", "        if neg:\n            return '-' + value\n        return int(value)"),
    'rare_65537': ("if x == 0:", "if x in (0, 65537):"),
}


def emit(path, value):
    Path(path).write_text(json.dumps(value, sort_keys=True, separators=(',', ':')) + '\n')


def load_target(path):
    spec = importlib.util.spec_from_file_location('baseconv', path)
    module = importlib.util.module_from_spec(spec)
    sys.modules['baseconv'] = module
    spec.loader.exec_module(module)
    return module


def render(number, alphabet):
    """Independent oracle: divmod on Python integers, never upstream _convert."""
    sign = '-' if number < 0 else ''
    number = abs(number)
    result = []
    while number:
        number, digit = divmod(number, len(alphabet))
        result.append(alphabet[digit])
    return sign, ''.join(reversed(result)) if result else alphabet[0]


def case_from_bytes(data):
    data = bytes(data).ljust(11, b'\0')[:11]
    index = data[0] % 7
    operation = data[1] % 2
    flags = data[2]
    number = int.from_bytes(data[3:11], 'little')
    negative = bool(flags & 1)
    zeros = (flags >> 1) % 4
    alphabet = ALPHABETS[index]
    sign = '$' if index == 6 else '-'
    _, digits = render(number, alphabet)
    if operation == 0:
        argument = ('-' if negative else '') + '0' * zeros + str(number)
        expected = (sign if negative else '') + digits
    else:
        argument = (sign if negative else '') + alphabet[0] * zeros + digits
        expected = ('-' if negative else '') + str(number)
    return index, operation, argument, expected


class Counterexample(AssertionError):
    pass


class Observer:
    def __init__(self, module, result, budget, seconds):
        self.module, self.result = module, str(result)
        self.budget, self.seconds = budget, seconds
        self.started = time.monotonic()
        self.calls = 0
        self.first = None

    def snapshot(self, status):
        return {'status': status, 'calls': self.calls,
                'elapsed_seconds': time.monotonic() - self.started,
                'instrumented_target_functions': getattr(self, 'instrumented_target_functions', None),
                'time_to_first_counterexample_seconds': None if self.first is None else self.first['seconds'],
                'first_counterexample': self.first}

    def check(self, data):
        if self.calls >= self.budget or time.monotonic() - self.started > self.seconds:
            raise BudgetFinished()
        self.calls += 1
        index, operation, argument, expected = case_from_bytes(data)
        converter = getattr(self.module, NAMES[index])
        try:
            actual = (converter.encode if operation == 0 else converter.decode)(argument)
            mismatch = type(actual) is not str or actual != expected
        except Exception as error:
            actual = {'exception': type(error).__name__, 'message': str(error)}
            mismatch = True
        if mismatch:
            if self.first is None:
                self.first = {'seconds': time.monotonic() - self.started, 'unix_seconds': time.time(), 'call': self.calls,
                              'converter': NAMES[index], 'operation': 'encode' if operation == 0 else 'decode',
                              'argument': argument, 'expected': expected, 'actual': actual}
                emit(self.result, self.snapshot('counterexample'))
            raise Counterexample(json.dumps(self.first, sort_keys=True))


class BudgetFinished(Exception):
    pass


def hypothesis_run(module, result, budget, seconds, seed):
    from hypothesis import HealthCheck, Phase, given, seed as set_seed, settings, strategies as st
    observer = Observer(module, result, budget, seconds)

    @set_seed(seed)
    @settings(max_examples=budget, database=None, deadline=None,
              phases=[Phase.generate], suppress_health_check=list(HealthCheck))
    @given(st.binary(min_size=11, max_size=11))
    def property_test(data):
        observer.check(data)

    try:
        property_test()
    except Counterexample:
        emit(result, observer.snapshot('counterexample'))
        return False
    except BudgetFinished:
        emit(result, observer.snapshot('budget_exhausted'))
        return True
    emit(result, observer.snapshot('budget_exhausted'))
    return True


def atheris_run(args):
    import atheris
    # Instrument the target and the semantic callback, not a pseudo-random loop.
    module = load_target(args.target)
    target_functions = []
    for name, value in vars(module.BaseConverter).items():
        if callable(value) and hasattr(value, '__code__'):
            atheris.instrument_func(value)
            target_functions.append(name)
    observer = Observer(module, args.result, args.budget, args.seconds)
    observer.instrumented_target_functions = target_functions
    atheris.instrument_func(Observer.check)
    atheris.instrument_func(case_from_bytes)
    atheris.instrument_func(render)

    @atheris.instrument_func
    def callback(data):
        try:
            observer.check(data)
        except BudgetFinished:
            emit(args.result, observer.snapshot('budget_exhausted'))
            os._exit(0)
        if observer.calls >= args.budget:
            # libFuzzer terminates the interpreter at -runs; persist before that.
            emit(args.result, observer.snapshot('budget_exhausted'))
            os._exit(0)
    emit(args.result, dict(observer.snapshot('started'), instrumented_target_functions=target_functions))
    atheris.Setup([sys.argv[0], '-seed=' + str(args.seed), '-runs=' + str(args.budget + 1),
                   '-max_len=11', '-timeout=2', '-print_final_stats=1',
                   '-artifact_prefix=' + str(Path(args.result).parent) + '/'], callback)
    try:
        atheris.Fuzz()
    except BudgetFinished:
        pass
    emit(args.result, observer.snapshot('budget_exhausted'))


def prepare(workspace):
    workspace.mkdir(parents=True, exist_ok=True)
    archive = workspace / 'python-baseconv-1.2.2.tar.gz'
    if not archive.exists():
        urllib.request.urlretrieve(URL, archive)
    actual = hashlib.sha256(archive.read_bytes()).hexdigest()
    if actual != SDIST_SHA:
        raise ValueError('pinned sdist hash mismatch: ' + actual)
    with tarfile.open(archive) as bundle:
        source = bundle.extractfile('python-baseconv-1.2.2/baseconv.py').read().decode()
        license_text = bundle.extractfile('python-baseconv-1.2.2/LICENSE').read().decode()
    (workspace / 'UPSTREAM_LICENSE').write_text(license_text)
    fixture_shas = {}
    for name, mutation in MUTATIONS.items():
        target = workspace / name / 'baseconv.py'
        target.parent.mkdir(exist_ok=True)
        changed = source
        if mutation is not None:
            before, after = mutation
            if source.count(before) != 1:
                raise ValueError('mutation not unique: ' + name)
            changed = source.replace(before, after)
        target.write_text(changed)
        fixture_shas[name] = hashlib.sha256(target.read_bytes()).hexdigest()
    emit(workspace / 'fixture-provenance.json', {'url': URL, 'sdist_sha256': SDIST_SHA,
         'license': 'Python Software Foundation License version 2', 'fixture_sha256': fixture_shas,
         'changes': {name: mutation for name, mutation in MUTATIONS.items() if mutation}})


def invalid_controls(target):
    """Separate invalid-input observations; never count expected errors as bug kills."""
    module = load_target(target)
    cases = [('encode', '3.14', ValueError), ('decode', '?', ValueError),
             ('encode', '', IndexError), ('decode', '', IndexError),
             ('encode', '+1', ValueError)]
    results = []
    for operation, argument, expected in cases:
        try:
            value = getattr(module.base2, operation)(argument)
            results.append({'operation': operation, 'argument': argument, 'actual': repr(value), 'matches': False})
        except Exception as error:
            results.append({'operation': operation, 'argument': argument, 'exception': type(error).__name__,
                            'matches': type(error) is expected})
    return results


def compact_cj(report):
    if not isinstance(report, dict):
        return {}
    result = {key: report.get(key) for key in ['verdict', 'strength', 'summary']}
    result['stages'] = [{'name': stage.get('name'), 'status': stage.get('status'),
                         'message': stage.get('message'), 'duration_ms': stage.get('duration_ms'),
                         'detail': stage.get('detail') if stage.get('name') in
                         ('execute', 'test', 'outcome_matrix') else None}
                        for stage in report.get('stages', [])]
    return result


def run(args):
    workspace = Path(args.workspace).resolve()
    script = Path(__file__).resolve()
    prepare(workspace)
    environment = workspace / '.venv'
    if not environment.exists():
        environment.symlink_to(Path(sys.executable).parent.parent, target_is_directory=True)
    provenance = json.loads((workspace / 'fixture-provenance.json').read_text())
    variants = list(MUTATIONS)
    if args.rebuild:
        path = workspace / 'rebuild' / 'baseconv.py'
        path.parent.mkdir(exist_ok=True)
        path.write_bytes(Path(args.rebuild).read_bytes())
        variants.append('rebuild')
        provenance['fixture_sha256']['rebuild'] = hashlib.sha256(path.read_bytes()).hexdigest()
    rows = []
    seeds = [104729, 130363, 155921][:args.repeats]
    jobs = [(variant, engine, seed) for variant in variants for seed in seeds
            for engine in ['hypothesis', 'atheris', 'cj_zero_contract', 'cj_authoritative']]
    random.Random(20261019).shuffle(jobs)
    for variant, engine, seed in jobs:
        target = workspace / variant / 'baseconv.py'
        stem = workspace / 'raw' / (variant + '-' + engine + '-' + str(seed))
        stem.parent.mkdir(exist_ok=True)
        result = str(stem) + '.json'
        common = [sys.executable, str(script), 'worker', '--target', str(target),
                  '--result', result, '--budget', str(args.budget), '--seconds', str(args.seconds), '--seed', str(seed)]
        env = dict(os.environ)
        env['PATH'] = str(Path(sys.executable).parent) + ':/opt/homebrew/bin:/usr/bin:/bin'
        env['PYTHONHASHSEED'] = str(seed)
        env['PYTHONPATH'] = str(script.parent)
        if engine.startswith('cj_'):
            command = [str(Path(args.cj).resolve()), 'verify', '--file', str(target), '--language', 'python',
                       '--project-dir', str(workspace), '--no-repo-config', '--timeout-seconds', str(args.seconds),
                       '--memory-mb', '2048', '--complexity-threshold', '100', '--coverage-gate', 'none']
            if engine == 'cj_authoritative':
                test_file = workspace / variant / ('contract_' + str(seed) + '.py')
                (target.parent / 'baseconv_comparison.py').write_bytes(script.read_bytes())
                test_file.write_text('import baseconv\nfrom baseconv_comparison import hypothesis_run\n'
                                     'assert hypothesis_run(baseconv, ' + repr(result) + ', ' + str(args.budget) + ', ' +
                                     str(args.seconds) + ', ' + str(seed) + ')\n')
                command += ['--test-file', str(test_file), '--tests-only']
        else:
            command = common + ['--engine', engine]
        started = time.monotonic()
        started_unix = time.time()
        try:
            completed = subprocess.run(command, env=env, text=True, capture_output=True,
                                       timeout=args.seconds + 20, cwd=workspace)
            stdout, stderr, code = completed.stdout, completed.stderr, completed.returncode
        except subprocess.TimeoutExpired as error:
            stdout, stderr, code = error.stdout or '', error.stderr or '', 'timeout'
            if isinstance(stdout, bytes):
                stdout = stdout.decode(errors='replace')
            if isinstance(stderr, bytes):
                stderr = stderr.decode(errors='replace')
        elapsed = time.monotonic() - started
        Path(str(stem) + '.stdout').write_text(stdout)
        Path(str(stem) + '.stderr').write_text(stderr)
        row = {'variant': variant, 'engine': engine, 'seed': seed, 'command': command,
               'wall_seconds': elapsed, 'returncode': code, 'budget_calls': args.budget,
               'budget_seconds': args.seconds}
        if Path(result).exists():
            row['observation'] = json.loads(Path(result).read_text())
            first = row['observation'].get('first_counterexample')
            if first:
                row['time_to_first_counterexample_wall_seconds'] = first['unix_seconds'] - started_unix
        if engine.startswith('cj_'):
            try:
                report = json.loads(stdout)
                row['cj'] = compact_cj(report)
            except (json.JSONDecodeError, TypeError):
                row['infrastructure_error'] = 'No JSON report: ' + stderr[-1000:]
        if engine == 'atheris':
            row['engine_log_tail'] = stderr[-1200:]
        if 'observation' not in row and not engine.startswith('cj_'):
            row['infrastructure_error'] = stderr[-2000:]
        rows.append(row)
        print(json.dumps({'completed': len(rows), 'total': len(jobs), 'variant': variant, 'engine': engine,
                          'status': row.get('observation', {}).get('status'), 'wall_seconds': elapsed}), flush=True)
        emit(workspace / 'results.json', {'metadata': metadata(args, provenance), 'runs': rows,
             'invalid_controls': invalid_controls(workspace / 'clean' / 'baseconv.py')})


def metadata(args, provenance):
    versions = {}
    for package in ['hypothesis', 'atheris', 'ruff', 'pythonfuzz']:
        try:
            versions[package] = importlib.metadata.version(package)
        except importlib.metadata.PackageNotFoundError:
            versions[package] = None
    cj = Path(args.cj).resolve()
    version = subprocess.run([str(cj), '--version'], capture_output=True, text=True).stdout.strip()
    return {'python': sys.version, 'executable': sys.executable, 'platform': platform.platform(),
            'machine': platform.machine(), 'cpu_count': os.cpu_count(), 'packages': versions,
            'cj_version': version, 'cj_binary_sha256': hashlib.sha256(cj.read_bytes()).hexdigest(),
            'benchmark_sha256': hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
            'provenance': provenance, 'argv': sys.argv, 'seeds': [104729, 130363, 155921][:args.repeats],
            'oracle': 'Exact string output from independent Python-int/divmod oracle; valid encode/decode only',
            'hypothesis_shrinking': False, 'atheris_instrumentation': 'instrument_func(BaseConverter methods, callback, Observer.check, case_from_bytes, render)',
            'job_order_seed': 20261019}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('mode', choices=['prepare', 'run', 'worker'])
    parser.add_argument('--workspace', default='/tmp/cj-baseconv-eval-20261019')
    parser.add_argument('--cj')
    parser.add_argument('--rebuild')
    parser.add_argument('--target')
    parser.add_argument('--result')
    parser.add_argument('--engine', choices=['hypothesis', 'atheris'])
    parser.add_argument('--seed', type=int, default=104729)
    parser.add_argument('--repeats', type=int, default=3)
    parser.add_argument('--budget', type=int, default=2000)
    parser.add_argument('--seconds', type=float, default=5)
    args = parser.parse_args()
    if args.mode == 'prepare':
        prepare(Path(args.workspace))
    elif args.mode == 'run':
        run(args)
    elif args.engine == 'atheris':
        atheris_run(args)
    else:
        hypothesis_run(load_target(args.target), args.result, args.budget, args.seconds, args.seed)


if __name__ == '__main__':
    main()
