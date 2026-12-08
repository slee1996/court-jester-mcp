"""Exercise reviewed contracts, exact instance comparison, repair and shrinking.

Uses real engines selected with --engines; missing requested capabilities fail.
All candidate and reference files are disposable physical copies.
"""
import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--engines', default='deterministic')
    parser.add_argument('--project-env', type=Path)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    binary = args.binary.resolve()
    engines = args.engines.split(',')
    records = []
    args.output.parent.mkdir(parents=True, exist_ok=True)

    def invoke(arguments, expected=None):
        command = [str(binary)] + [str(value) for value in arguments]
        completed = subprocess.run(command, text=True, capture_output=True, timeout=120)
        try:
            report = json.loads(completed.stdout)
        except ValueError:
            raise AssertionError({'command': command, 'stdout': completed.stdout, 'stderr': completed.stderr})
        records.append({'command': command, 'exit': completed.returncode,
                        'report': report, 'stderr': completed.stderr})
        args.output.write_text(json.dumps({'engines': engines, 'records': records}, indent=2) + '\n')
        assert completed.returncode == {'pass': 0, 'fail': 1, 'inconclusive': 3}[report['verdict']], records[-1]
        if expected:
            assert report['verdict'] == expected, records[-1]
        return report

    with tempfile.TemporaryDirectory(prefix='cj-contract-smoke-') as temporary:
        root = Path(temporary)
        candidate, baseline = root / 'candidate', root / 'reference'
        candidate.mkdir()
        baseline.mkdir()
        source = ROOT / 'bench/baseconv_rebuild/baseconv.py'
        reference = ROOT / 'bench/baseconv_rebuild/upstream.py'
        shutil.copy2(source, candidate / 'baseconv.py')
        shutil.copy2(reference, baseline / 'baseconv.py')
        original = (candidate / 'baseconv.py').read_text()
        reference_hash = hashlib.sha256((baseline / 'baseconv.py').read_bytes()).hexdigest()
        if args.project_env:
            (candidate / '.venv').symlink_to(args.project_env.resolve(), target_is_directory=True)
        common = ['--file', candidate / 'baseconv.py', '--language', 'python', '--project-dir', candidate, '--no-repo-config', '--timeout-seconds', '30', '--memory-mb', '2048']
        requirements = sum((['--require-capability', engine] for engine in engines if engine != 'deterministic'), [])
        invoke(['doctor'] + common + requirements, 'pass')
        draft_path = root / 'draft.json'
        invoke(['contract', 'init'] + common + ['--contract-file', draft_path], 'inconclusive')
        draft = json.loads(draft_path.read_text())
        assert draft['approved'] is False
        invoke(['contract', 'run'] + common + ['--contract-file', draft_path], 'inconclusive')
        contract = {'schema_version': 1, 'approved': True, 'callables': [
            {'path': name + '.encode', 'domains': [{'type': 'integer', 'min': str(-(10**40)), 'max': str(10**40)}], 'oracle': {'kind': 'differential'}}
            for name in ('base2', 'base16', 'base36', 'base56', 'base58', 'base62', 'base64')
        ]}
        spec = importlib.util.spec_from_file_location('reference', baseline / 'baseconv.py')
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        contract['callables'] += [
            {'path': name + '.decode',
             'domains': [{'type': 'enum', 'values': [getattr(module, name).encode(value) for value in range(-128, 129)]}],
             'oracle': {'kind': 'differential'}}
            for name in ('base2', 'base16', 'base36', 'base56', 'base58', 'base62', 'base64')
        ]
        contract_path = root / 'reviewed.json'
        contract_path.write_text(json.dumps(contract))
        base = ['--base-file', baseline / 'baseconv.py', '--base-project-dir', baseline]
        invoke(['verify'] + common + base + ['--contract-file', contract_path, '--max-calls', '100'], 'pass')
        contract['callables'] = contract['callables'][:1]
        contract_path.write_text(json.dumps(contract))
        for engine in engines:
            flags = ['--contract-file', contract_path, '--engine', engine, '--max-calls', '300']
            invoke(['contract', 'run'] + common + base + flags, 'pass')
            (candidate / 'baseconv.py').write_text(original.replace('return to_digits[0]', "return ''"))
            shutil.rmtree(candidate / '__pycache__', ignore_errors=True)
            failed = invoke(['contract', 'run'] + common + base + flags, 'fail')
            assert failed['failure']['admission'] == 'in_domain', failed
            replay = {'path': failed['failure']['path'], 'args': failed['failure']['args']}
            invoke(['contract', 'run'] + common + base + flags + ['--replay-json', json.dumps(replay)], 'fail')
            (candidate / 'baseconv.py').write_text(original)
            shutil.rmtree(candidate / '__pycache__', ignore_errors=True)
            invoke(['contract', 'run'] + common + base + flags + ['--replay-json', json.dumps(replay)], 'pass')
        # Explicit constructor recipe: no hand-written forwarding function.
        contract['callables'] = [{'path': 'encode', 'constructor': {'path': 'BaseConverter', 'args': ['零一二三'], 'kwargs': {'sign': '~'}}, 'domains': [{'type': 'integer', 'min': -1000, 'max': 1000}], 'oracle': {'kind': 'differential'}}]
        contract_path.write_text(json.dumps(contract))
        invoke(['contract', 'run'] + common + base + ['--contract-file', contract_path, '--max-calls', '50'], 'pass')
        if 'hypothesis' in engines:
            threshold = candidate / 'threshold.py'
            threshold.write_text('def threshold(value: int) -> int:\n    return int(value >= 10)\n')
            shrink_contract = {'schema_version': 1, 'approved': True, 'callables': [{'path': 'threshold', 'domains': [{'type': 'integer', 'min': 0, 'max': 1000}], 'oracle': {'kind': 'equals', 'value': 0}}]}
            contract_path.write_text(json.dumps(shrink_contract))
            flags = ['--file', threshold, '--language', 'python', '--project-dir', candidate, '--contract-file', contract_path, '--engine', 'hypothesis', '--max-calls', '1000', '--timeout-seconds', '30', '--memory-mb', '2048']
            shrunk = invoke(['contract', 'run'] + flags, 'fail')
            assert shrunk['failure']['minimized'] is True, shrunk
            assert shrunk['failure']['args'] == [10], shrunk
            invoke(['contract', 'run'] + flags + ['--replay-json', json.dumps({'path': 'threshold', 'args': [-1]})], 'inconclusive')
        assert reference_hash == hashlib.sha256((baseline / 'baseconv.py').read_bytes()).hexdigest()
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps({'engines': engines, 'records': records, 'reference_unchanged': True}, indent=2) + '\n')
    print(json.dumps({'status': 'passed', 'engines': engines, 'commands': len(records), 'output': str(args.output)}))


if __name__ == '__main__':
    main()
