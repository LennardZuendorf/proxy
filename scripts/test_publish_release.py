import importlib.util
import json
import os
import pathlib
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch

ROOT = pathlib.Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location('publish', ROOT / 'scripts/publish-release.py')
publish = importlib.util.module_from_spec(spec)
spec.loader.exec_module(publish)


class ReleaseTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.path = pathlib.Path(self.tmp.name)
        self.dist = self.path / 'dist'
        self.hosted = self.path / 'hosted'
        self.hosted.mkdir()
        binary = self.path / 'binary'
        binary.write_text('#!/bin/sh\necho rproxy 1.2.3\n')
        binary.chmod(0o755)
        for target in ('aarch64-apple-darwin', 'x86_64-apple-darwin', 'x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu'):
            subprocess.run(['python3', str(ROOT / 'scripts/package-release.py'), 'package', '1.2.3', target, str(binary), __file__, __file__, str(self.dist)], check=True)
        for target in ('aarch64-apple-darwin', 'x86_64-apple-darwin'):
            (self.dist / f'rproxy-ui-1.2.3-{target}.dmg').write_bytes(b'image' + b'koly' + bytes(508))
        subprocess.run(['python3', str(ROOT / 'scripts/package-release.py'), 'checksums', '1.2.3', str(self.dist)], check=True)
        self.draft = True
        self.edits = 0
        self.real_run = subprocess.run
        self.patchers = [patch.object(publish, 'gh', self.fake_gh), patch.object(publish.subprocess, 'run', self.fake_run), patch.dict(os.environ, {'GITHUB_REPOSITORY': 'LennardZuendorf/proxy', 'GH_TOKEN': 'secret'})]
        for item in self.patchers:
            item.start()
            self.addCleanup(item.stop)

    def fake_gh(self, *args, **kwargs):
        if args[:2] == ('release', 'view'):
            return subprocess.CompletedProcess(args, 0, json.dumps({'tagName': 'v1.2.3', 'isDraft': self.draft, 'assets': [{'name': p.name} for p in self.hosted.iterdir()]}), '')
        if args[:2] == ('release', 'download'):
            dest = pathlib.Path(args[args.index('--dir') + 1])
            for path in self.hosted.iterdir():
                shutil.copyfile(path, dest / path.name)
        elif args[:2] == ('release', 'upload'):
            for name in args[3:]:
                path = pathlib.Path(name)
                shutil.copyfile(path, self.hosted / path.name)
        elif args[:2] == ('release', 'edit'):
            self.edits += 1
            self.draft = False
        else:
            raise AssertionError(args)
        return subprocess.CompletedProcess(args, 0, '', '')

    def fake_run(self, args, **kwargs):
        if args[0] == 'curl':
            self.assertNotIn('GH_TOKEN', kwargs['env'])
            self.assertNotIn('GITHUB_TOKEN', kwargs['env'])
            self.assertFalse(self.draft)
            shutil.copyfile(self.hosted / args[-1].split('/')[-1], pathlib.Path(args[args.index('--output') + 1]))
            return subprocess.CompletedProcess(args, 0)
        return self.real_run(args, **kwargs)

    def test_incomplete_draft_is_filled_then_published_and_replay_is_unchanged(self):
        first = next(self.dist.iterdir())
        shutil.copyfile(first, self.hosted / first.name)
        publish.main('v1.2.3', '1.2.3', str(self.dist))
        self.assertEqual(self.edits, 1)
        self.assertEqual({p.name for p in self.hosted.iterdir()}, {p.name for p in self.dist.iterdir()})
        publish.main('v1.2.3', '1.2.3', str(self.dist))
        self.assertEqual(self.edits, 1)

    def test_conflicting_draft_stays_unpublished(self):
        first = next(self.dist.iterdir())
        (self.hosted / first.name).write_bytes(b'wrong')
        with self.assertRaisesRegex(ValueError, 'conflicting'):
            publish.main('v1.2.3', '1.2.3', str(self.dist))
        self.assertTrue(self.draft)
        self.assertEqual(self.edits, 0)

    def test_published_release_missing_asset_fails(self):
        self.draft = False
        with self.assertRaisesRegex(ValueError, 'missing assets'):
            publish.main('v1.2.3', '1.2.3', str(self.dist))


if __name__ == '__main__':
    unittest.main()
