import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).with_name('secret-scan.sh')
# Built at run time, so this file holds nothing the scan would report.
TOKEN = 'ghp_' + 'a1' * 18
# No inherited Git routing (a hook sets GIT_DIR) and no user configuration or hooks.
ENV = {k: v for k, v in os.environ.items() if not k.startswith('GIT_')}
ENV.update(GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL=os.devnull)
ALLOW = "[[allowlists]]\npaths = [\n  '''^a\\.md$''',\n]\n"


class Repo:
    def __init__(self, test, files):
        tmp = tempfile.TemporaryDirectory()
        test.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        (self.root / 'scripts').mkdir()
        shutil.copy(SCRIPT, self.root / 'scripts')
        self.write(files)
        self.git('init', '-q')
        self.git('add', '-f', '.')
        self.git('commit', '-qm', 'files')

    def write(self, files):
        for path, text in files.items():
            (self.root / path).parent.mkdir(parents=True, exist_ok=True)
            (self.root / path).write_text(text)

    def git(self, *args):
        config = ['-c', 'user.name=t', '-c', 'user.email=t@example.invalid', '-c', 'commit.gpgsign=false']
        return subprocess.run(['git', *config, *args], cwd=self.root, env=ENV, check=True,
                              capture_output=True, text=True).stdout.strip()

    def scan(self, *args):
        run = subprocess.run(['bash', 'scripts/secret-scan.sh', *args], cwd=self.root, env=ENV,
                             capture_output=True, text=True)
        return run.returncode, run.stdout + run.stderr


class SecretScanTest(unittest.TestCase):
    def status(self, files, *args):
        return Repo(self, files).scan(*args)[0]

    def test_clean_commit_and_example_env_file_pass(self):
        self.assertEqual(self.status({'a.md': 'hello\n', '.env.example': 'KEY=\n', 'app/.env.example': 'KEY=\n'}), 0)

    def test_forbidden_path_is_reported_at_any_depth(self):
        for path in ('.env', 'a/b/.env', 'a/.env.local', 'a/id_rsa', 'a/id_ed25519', 'a/secrets/x',
                     'a/repos.local.json', 'a/key.pem', 'geheïm/.env', 'secrets/ü'):
            with self.subTest(path):
                self.assertEqual(self.status({path: 'x\n'}), 1)

    def test_credential_is_reported_by_place_without_printing_it(self):
        for path in ('a.md', 'geheïm "x".md'):
            status, output = Repo(self, {path: f'one\nkey {TOKEN}\n'}).scan()
            self.assertEqual(status, 1)
            self.assertIn(f'{path}:2', output)
            self.assertNotIn(TOKEN, output)

    def test_scan_that_git_cannot_finish_is_not_clean(self):
        repo = Repo(self, {'a.md': 'hello\n'})
        blob = repo.git('rev-parse', 'HEAD:a.md')
        (repo.root / '.git/objects' / blob[:2] / blob[2:]).unlink()
        self.assertEqual(repo.scan()[0], 2)

    def test_missing_revision_cannot_be_scanned(self):
        self.assertEqual(self.status({'a.md': 'x\n'}, '--rev', 'nope'), 2)

    def test_only_the_worktree_scan_sees_new_files(self):
        repo = Repo(self, {'a.md': 'x\n'})
        repo.write({'new.md': f'{TOKEN}\n'})
        self.assertEqual(repo.scan()[0], 0)
        self.assertEqual(repo.scan('--worktree')[0], 1)

    def test_worktree_scan_sees_an_ignored_tracked_file_once(self):
        repo = Repo(self, {'.gitignore': '.env.*\n', '.env.example': 'KEY=\n'})
        repo.write({'.env.example': f'KEY={TOKEN}\n', 'new.md': f'{TOKEN}\n'})
        status, output = repo.scan('--worktree')
        self.assertEqual(status, 1)
        self.assertIn('.env.example:1', output)
        self.assertIn('2 finding', output)

    def test_worktree_scan_sees_a_credential_staged_then_edited_away(self):
        repo = Repo(self, {'a.md': 'x\n'})
        repo.write({'a.md': f'{TOKEN}\n'})
        repo.git('add', 'a.md')
        repo.write({'a.md': 'x\n'})
        self.assertEqual(repo.scan('--worktree')[0], 1)

    def test_worktree_scan_reports_a_forbidden_file_staged_but_gone_from_disk(self):
        repo = Repo(self, {'a.md': 'x\n'})
        repo.write({'.env': 'x\n'})
        repo.git('add', '-f', '.env')
        (repo.root / '.env').unlink()
        self.assertEqual(repo.scan('--worktree')[0], 1)

    def test_allowlist_comes_from_what_is_scanned_and_matches_whole_paths(self):
        self.assertEqual(self.status({'a.md': f'{TOKEN}\n', '.gitleaks.toml': ALLOW}), 0)
        repo = Repo(self, {'a.md': f'{TOKEN}\n'})
        repo.write({'.gitleaks.toml': ALLOW})
        self.assertEqual(repo.scan()[0], 1)
        self.assertEqual(self.status({'a.md:b': f'{TOKEN}\n', '.gitleaks.toml': ALLOW}), 1)


if __name__ == '__main__':
    unittest.main()
