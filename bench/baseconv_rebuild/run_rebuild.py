"""Reproduce the source-informed rebuild and explicitly seeded repair exercise."""
import argparse
import hashlib
import json
from pathlib import Path
import platform
import shutil
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parent


def run(binary, project, contract):
    command = [str(binary), 'verify', '--file', str(project / 'baseconv.py'),
               '--language', 'python', '--project-dir', str(project),
               '--report-level', 'minimal', '--timeout-seconds', '20']
    if contract:
        command += ['--test-file', str(project / 'check_contract.py')]
    start = time.perf_counter()
    completed = subprocess.run(command, capture_output=True, text=True, timeout=90)
    report = json.loads(completed.stdout)
    assert completed.returncode == {'pass': 0, 'fail': 1, 'inconclusive': 3}[report['verdict']]
    return {'command': command, 'exit_code': completed.returncode,
            'wall_seconds': time.perf_counter() - start, 'report': report,
            'stderr': completed.stderr}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    binary = args.binary.resolve()
    source = (ROOT / 'baseconv.py').read_text()
    defect = "            return to_digits[0]"
    assert source.count(defect) == 1
    results = {'schema_version': 1, 'platform': platform.platform(),
               'python': platform.python_version(),
               'binary_sha256': hashlib.sha256(binary.read_bytes()).hexdigest(),
               'candidate_sha256': hashlib.sha256(source.encode()).hexdigest(),
               'description': 'Source-informed reconstruction; zero-case mutation deliberately seeded, not an organic agent error.',
               'runs': {}}
    with tempfile.TemporaryDirectory(prefix='cj-baseconv-rebuild-') as temp:
        project = Path(temp)
        for name in ('baseconv.py', 'upstream.py', 'check_contract.py'):
            shutil.copy2(ROOT / name, project / name)
        results['runs']['rebuilt_no_contract'] = run(binary, project, False)
        results['runs']['rebuilt_contract'] = run(binary, project, True)
        (project / 'baseconv.py').write_text(source.replace(defect, "            return ''"))
        # Do not permit same-size, same-second import caches to obscure the repair.
        shutil.rmtree(project / '__pycache__', ignore_errors=True)
        results['runs']['seeded_zero_bug_no_contract'] = run(binary, project, False)
        results['runs']['seeded_zero_bug_contract'] = run(binary, project, True)
        (project / 'baseconv.py').write_text(source)
        shutil.rmtree(project / '__pycache__', ignore_errors=True)
        results['runs']['repaired_contract'] = run(binary, project, True)
        smoke = subprocess.run(['python3', str(project / 'check_contract.py')], capture_output=True, text=True, check=True)
        results['compatibility'] = json.loads(smoke.stdout)
    expected = {'rebuilt_no_contract': 'inconclusive', 'rebuilt_contract': 'pass',
                'seeded_zero_bug_no_contract': 'inconclusive',
                'seeded_zero_bug_contract': 'fail', 'repaired_contract': 'pass'}
    for name, verdict in expected.items():
        assert results['runs'][name]['report']['verdict'] == verdict, (name, results['runs'][name]['report'])
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(results, indent=2, sort_keys=True) + '\n')
    print(json.dumps({'compatibility': results['compatibility'], 'verdicts': {name: run['report']['verdict'] for name, run in results['runs'].items()}, 'output': str(args.output)}, indent=2))


if __name__ == '__main__':
    main()
