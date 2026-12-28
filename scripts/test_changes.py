import os
from pathlib import Path
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).with_name('changes.py')
ALL = 'spec lint test macos e2e menu'


def selected(cwd, *args):
    env = {k: v for k, v in os.environ.items() if k != 'GITHUB_OUTPUT' and not k.startswith('GIT_')}
    out = subprocess.run(['python3', str(SCRIPT), *args], cwd=cwd, env=env, check=True,
                         capture_output=True, text=True).stdout
    return ' '.join(line.split('=')[0] for line in out.splitlines() if line.endswith('=true'))


class ChangesTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.repo = Path(tmp.name)
        self.git('init', '-q', '-b', 'main')
        self.write('src/old.rs')
        self.commit()
        self.base = self.git('rev-parse', 'HEAD').strip()

    def git(self, *args):
        config = ['-c', 'user.name=t', '-c', 'user.email=t@example.invalid', '-c', 'commit.gpgsign=false']
        env = {k: v for k, v in os.environ.items() if not k.startswith('GIT_')}
        return subprocess.run(['git', *config, *args], cwd=self.repo, env=env, check=True,
                              capture_output=True, text=True).stdout

    def write(self, path, text='x\n'):
        (self.repo / path).parent.mkdir(parents=True, exist_ok=True)
        (self.repo / path).write_text(text)

    def commit(self):
        self.git('add', '-A')
        self.git('commit', '-q', '-m', 'change')

    def test_each_changed_file_selects_its_checks(self):
        for path, expected in [
            ('docs/spec/plan.md', 'spec'),
            ('docs/superpowers/specs/x.md', 'spec'),
            ('README.md', ''),
            ('AGENTS.md', ''),
            ('docs/verification.md', ''),
            ('src/new.rs', 'lint test macos e2e'),
            ('plugins/omp/skills/rproxy/SKILL.md', 'lint test e2e'),
            ('assets/brand/icon.svg', 'lint test macos menu'),
            ('crates/rproxy-menu-bar/ui/src/main.tsx', 'lint test macos menu'),
            ('packaging/homebrew/render', 'lint test'),
            ('scripts/test_publish_release.py', 'lint test'),
            ('tests/integration/x.py', 'lint test macos'),
            ('tests/e2e/x.py', 'lint e2e'),
            ('tests/loopback.py', ALL),
            ('Cargo.lock', ALL),
            ('.github/workflows/ci.yml', ALL),
            ('scripts/changes.py', ALL),
            ('something/new', ALL),
        ]:
            with self.subTest(path=path):
                self.write(path)
                self.assertEqual(selected(self.repo, '--base', self.base), expected)
                (self.repo / path).unlink()

    def test_a_rename_counts_both_sides(self):
        (self.repo / 'docs').mkdir()
        self.git('mv', 'src/old.rs', 'docs/old.md')
        self.commit()
        self.assertEqual(selected(self.repo, '--base', self.base), 'lint test macos e2e')

    def test_a_pull_request_ignores_what_only_the_base_branch_changed(self):
        self.git('checkout', '-q', '-b', 'topic')
        self.write('docs/note.md')
        self.commit()
        self.git('checkout', '-q', 'main')
        self.write('src/main_only.rs')
        self.commit()
        self.git('checkout', '-q', 'topic')
        self.assertEqual(selected(self.repo, '--base', 'main'), '')
        self.assertEqual(selected(self.repo, '--base', 'main', '--exact'), 'lint test macos e2e')

    def test_anything_uncertain_runs_everything(self):
        for args in [('--base', self.base), ('--base', ''), ('--base', '0' * 40),
                     ('--base', 'missing'), ('--all',)]:
            with self.subTest(args=args):
                self.assertEqual(selected(self.repo, *args), ALL)


if __name__ == '__main__':
    unittest.main()
