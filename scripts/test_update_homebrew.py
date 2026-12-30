from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).with_name('update-homebrew.py')
ENTRY = SCRIPT.parent.parent / 'packaging/homebrew/render'
TARGETS = ('aarch64-apple-darwin', 'x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu')


class RenderTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name)

    def render(self, sums):
        (self.path / 'rel').mkdir(exist_ok=True)
        (self.path / 'rel/SHA256SUMS').write_text(sums)
        # The tap runs this entry point, with relative arguments, from another directory.
        return subprocess.run(['sh', str(ENTRY), 'rel', 'out'], cwd=self.path, text=True, capture_output=True)

    def sums(self, version):
        archives = [f'rproxy-{version}-{target}.tar.gz' for target in TARGETS]
        assets = [*archives, f'rproxy-ui-{version}-aarch64-apple-darwin.dmg']
        return ''.join(f'{str(n) * 64}  {asset}\n' for n, asset in enumerate(assets))

    def test_render_writes_the_formula_and_cask_with_release_digests(self):
        result = self.render(self.sums('2.0.1'))
        self.assertEqual(result.returncode, 0, result.stderr)
        out = self.path / 'out'
        self.assertEqual(sorted(str(p.relative_to(out)) for p in out.rglob('*') if p.is_file()), ['Casks/rproxy-ui.rb', 'Formula/rproxy.rb'])
        formula = (out / 'Formula/rproxy.rb').read_text()
        for n, target in enumerate(TARGETS):
            url = f'https://github.com/LennardZuendorf/proxy/releases/download/v2.0.1/rproxy-2.0.1-{target}.tar.gz'
            indent = '  ' if target == 'aarch64-apple-darwin' else '      '
            self.assertIn(f'url "{url}"\n{indent}sha256 "{str(n) * 64}"', formula)
        self.assertIn('depends_on arch: :arm64', formula)
        self.assertIn('pkgshare.install "LICENSE", "THIRD-PARTY-NOTICES.txt"', formula)
        cask = (out / 'Casks/rproxy-ui.rb').read_text()
        self.assertIn('https://github.com/LennardZuendorf/proxy/releases/download/v#{version}/rproxy-ui-#{version}-aarch64-apple-darwin.dmg', cask)
        self.assertIn(f'sha256 "{"3" * 64}"', cask)
        self.assertIn('depends_on arch: :arm64', cask)
        if shutil.which('ruby'):
            for file in ('Formula/rproxy.rb', 'Casks/rproxy-ui.rb'):
                subprocess.run(['ruby', '-c', str(out / file)], check=True, capture_output=True)

    def test_bad_checksum_files_write_nothing(self):
        line = f'{"a" * 64}  rproxy-1.2.3-{TARGETS[0]}.tar.gz\n'
        complete = self.sums('1.2.3')
        missing_image = '\n'.join(complete.splitlines()[:-1]) + '\n'
        intel_image = f'{"a" * 64}  rproxy-ui-1.2.3-x86_64-apple-darwin.dmg\n'
        for sums in ['invalid\n', line, line * 4, self.sums('1.2.3-rc1'), complete + self.sums('1.2.4'), missing_image, complete + intel_image]:
            with self.subTest(sums=sums[:80]):
                self.assertNotEqual(self.render(sums).returncode, 0)
                self.assertFalse((self.path / 'out/Formula/rproxy.rb').exists())
                self.assertFalse((self.path / 'out/Casks/rproxy-ui.rb').exists())


if __name__ == '__main__':
    unittest.main()
