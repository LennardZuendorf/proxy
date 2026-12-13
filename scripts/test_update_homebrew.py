import importlib.util
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).with_name('update-homebrew.py')
TAP = Path(__file__).parent / 'fixtures/homebrew'
TARGETS = ('aarch64-apple-darwin', 'x86_64-apple-darwin', 'x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu')

class UpdaterTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.path = Path(self.tmp.name)
        self.tap = self.path / 'tap'
        shutil.copytree(TAP, self.tap)
        (self.tap / "Formula").mkdir(exist_ok=True)

    def run_update(self, mode, version, digest='a'):
        sums = self.path / 'SHA256SUMS'
        sums.write_text(''.join(f'{digest * 64}  rproxy-{version}-{t}.tar.gz\n' for t in TARGETS))
        return subprocess.run(['python3', str(SCRIPT), mode, version, str(sums), str(self.tap)], text=True, capture_output=True)

    def snapshot(self):
        return {str(p.relative_to(self.tap)): p.read_bytes() for p in self.tap.rglob('*') if p.is_file()}

    def bootstrap(self):
        result = self.run_update('bootstrap', '1.2.3')
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_bootstrap_stages_registry_readme_and_formula(self):
        before = self.snapshot()
        self.bootstrap()
        after = self.snapshot()
        self.assertEqual({k for k in after if before.get(k) != after[k]}, {'Formula/rproxy.rb', 'packages.json', 'README.md'})
        registry = json.loads((self.tap / 'packages.json').read_text())
        self.assertIn({'token':'rproxy', 'type':'formula', 'project':'LennardZuendorf/proxy', 'platforms':['macos', 'linux']}, registry['packages'])
        formula = (self.tap / 'Formula/rproxy.rb').read_text()
        self.assertIn('pkgshare.install "LICENSE", "THIRD-PARTY-NOTICES.txt"', formula)
        for target in TARGETS:
            self.assertIn(f'https://github.com/LennardZuendorf/proxy/releases/download/v1.2.3/rproxy-1.2.3-{target}.tar.gz', formula)
        self.assertEqual(subprocess.run(['ruby', '-c', str(self.tap / 'Formula/rproxy.rb')], capture_output=True).returncode, 0)

    def test_newer_changes_only_formula_and_replay_or_older_do_nothing(self):
        self.bootstrap()
        before = self.snapshot()
        result = self.run_update('update', '1.10.0', 'b')
        self.assertEqual((result.returncode, result.stdout.strip()), (0, 'changed'), result.stderr)
        after = self.snapshot()
        self.assertEqual({k for k in after if before.get(k) != after[k]}, {'Formula/rproxy.rb'})
        for version, digest, expected in [('1.10.0', 'b', 'unchanged'), ('1.9.9', 'c', 'older')]:
            result = self.run_update('update', version, digest)
            self.assertEqual((result.returncode, result.stdout.strip()), (0, expected), result.stderr)
            self.assertEqual(self.snapshot(), after)

    def test_same_version_metadata_change_is_a_noop(self):
        self.bootstrap()
        path = self.tap / 'Formula/rproxy.rb'
        path.write_text(path.read_text().replace('Local proxy for AI providers', 'A different description'))
        before = self.snapshot()
        result = self.run_update('update', '1.2.3')
        self.assertEqual((result.returncode, result.stdout.strip()), (0, 'unchanged'), result.stderr)
        self.assertEqual(self.snapshot(), before)

    def test_same_version_drift_and_wrong_owner_refused_without_changes(self):
        self.bootstrap()
        before = self.snapshot()
        result = self.run_update('update', '1.2.3', 'b')
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.snapshot(), before)
        registry_path = self.tap / 'packages.json'
        registry = json.loads(registry_path.read_text())
        next(p for p in registry['packages'] if p['token'] == 'rproxy')['project'] = 'other/project'
        registry_path.write_text(json.dumps(registry))
        before = self.snapshot()
        result = self.run_update('update', '1.3.0')
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.snapshot(), before)

    def test_invalid_version_and_duplicate_or_missing_checksums_do_not_change_tap(self):
        before = self.snapshot()
        self.assertNotEqual(self.run_update('bootstrap', '1.2.3-rc1').returncode, 0)
        sums = self.path / 'sums'
        duplicate = f'{"a" * 64}  rproxy-1.2.3-{TARGETS[0]}.tar.gz\n'
        sums.write_text(duplicate * 4)
        result = subprocess.run(['python3', str(SCRIPT), 'bootstrap', '1.2.3', str(sums), str(self.tap)], capture_output=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.snapshot(), before)

    def test_malformed_checksums_do_not_change_tap(self):
        before = self.snapshot()
        sums = self.path / 'sums'
        sums.write_text('invalid\n')
        result = subprocess.run(['python3', str(SCRIPT), 'bootstrap', '1.2.3', str(sums), str(self.tap)], capture_output=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.snapshot(), before)

    def test_render_writes_only_the_formula_without_a_registry(self):
        sums = self.path / 'SHA256SUMS'
        sums.write_text(''.join(f'{"d" * 64}  rproxy-1.2.3-{t}.tar.gz\n' for t in TARGETS))
        out = self.path / 'rendered'
        result = subprocess.run(['python3', str(SCRIPT), 'render', '1.2.3', str(sums), str(out)], text=True, capture_output=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual([str(p.relative_to(out)) for p in out.rglob('*') if p.is_file()], ['Formula/rproxy.rb'])
        spec = importlib.util.spec_from_file_location('update_homebrew', SCRIPT)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        expected = module.formula('1.2.3', module.checksums(sums, '1.2.3'))
        self.assertEqual((out / 'Formula/rproxy.rb').read_text(), expected)

    def test_render_entry_point_runs_from_another_cwd_with_relative_arguments(self):
        rel = self.path / 'rel'
        rel.mkdir()
        (rel / 'SHA256SUMS').write_text(''.join(f'{"e" * 64}  rproxy-2.0.1-{t}.tar.gz\n' for t in TARGETS))
        entry = SCRIPT.parent.parent / 'packaging/homebrew/render'
        result = subprocess.run(['sh', str(entry), 'rel', 'out'], cwd=self.path, text=True, capture_output=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        files = sorted(str(p.relative_to(self.path / 'out')) for p in (self.path / 'out').rglob('*') if p.is_file())
        self.assertEqual(files, ['Formula/rproxy.rb'])
        self.assertIn('releases/download/v2.0.1/rproxy-2.0.1-aarch64-apple-darwin.tar.gz', (self.path / 'out/Formula/rproxy.rb').read_text())
        bad = subprocess.run(['sh', str(entry), 'missing', 'out2'], cwd=self.path, capture_output=True)
        self.assertNotEqual(bad.returncode, 0)

if __name__ == '__main__':
    unittest.main()
