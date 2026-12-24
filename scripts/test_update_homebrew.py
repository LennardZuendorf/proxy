from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).with_name('update-homebrew.py')
ENTRY = SCRIPT.parent.parent / 'packaging/homebrew/render'
TARGETS = ('aarch64-apple-darwin', 'x86_64-apple-darwin', 'x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu')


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
        return ''.join(f'{str(n) * 64}  rproxy-{version}-{t}.tar.gz\n' for n, t in enumerate(TARGETS))

    def test_render_writes_only_the_formula_for_all_four_archives(self):
        result = self.render(self.sums('2.0.1'))
        self.assertEqual(result.returncode, 0, result.stderr)
        out = self.path / 'out'
        self.assertEqual([str(p.relative_to(out)) for p in out.rglob('*') if p.is_file()], ['Formula/rproxy.rb'])
        formula = (out / 'Formula/rproxy.rb').read_text()
        for n, target in enumerate(TARGETS):
            url = f'https://github.com/LennardZuendorf/proxy/releases/download/v2.0.1/rproxy-2.0.1-{target}.tar.gz'
            self.assertIn(f'url "{url}"\n      sha256 "{str(n) * 64}"', formula)
        self.assertIn('pkgshare.install "LICENSE", "THIRD-PARTY-NOTICES.txt"', formula)
        if shutil.which('ruby'):
            subprocess.run(['ruby', '-c', str(out / 'Formula/rproxy.rb')], check=True, capture_output=True)

    def test_bad_checksum_files_write_nothing(self):
        line = f'{"a" * 64}  rproxy-1.2.3-{TARGETS[0]}.tar.gz\n'
        for sums in ['invalid\n', line, line * 4, self.sums('1.2.3-rc1'), self.sums('1.2.3') + self.sums('1.2.4')]:
            with self.subTest(sums=sums[:80]):
                self.assertNotEqual(self.render(sums).returncode, 0)
                self.assertFalse((self.path / 'out/Formula/rproxy.rb').exists())


if __name__ == '__main__':
    unittest.main()
