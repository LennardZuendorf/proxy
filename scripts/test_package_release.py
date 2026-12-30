import pathlib
import shutil
import subprocess
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]
SCRIPT = ROOT / 'scripts/package-release.py'
TARGETS = ['aarch64-apple-darwin', 'x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu']


class ReleaseVersions(unittest.TestCase):
    def test_release_plan_requires_matching_stable_versions(self):
        version = '1.2.3'
        cli = f'name = "rproxy"\nversion = "{version}"\n'
        menu = f'name = "rproxy-menu-bar"\nversion = "{version}"\n'
        metadata = f'{{"version":"{version}"}}'
        fixture = {
            'Cargo.toml': '[package]\n' + cli,
            'Cargo.lock': '[[package]]\n' + cli,
            'crates/rproxy-menu-bar/Cargo.toml': '[package]\n' + menu,
            'crates/rproxy-menu-bar/Cargo.lock': '[[package]]\n' + menu,
            'crates/rproxy-menu-bar/tauri.conf.json': metadata,
            'crates/rproxy-menu-bar/ui/package.json': metadata,
            'crates/rproxy-menu-bar/ui/package-lock.json': f'{{"version":"{version}","packages":{{"":{metadata}}}}}',
        }
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            script = root / 'scripts/package-release.py'
            script.parent.mkdir()
            shutil.copyfile(SCRIPT, script)
            for name, contents in fixture.items():
                path = root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(contents)
            command = ['python3', str(script), 'version']
            self.assertEqual(subprocess.check_output(command, text=True).strip(), version)
            for name, contents in fixture.items():
                with self.subTest(file=name):
                    bad_version = '1.2.3-rc.1' if name == 'Cargo.toml' else '1.2.4'
                    # In the npm lock, leave the outer version valid and change the root package.
                    before, _, after = contents.rpartition(version)
                    (root / name).write_text(before + bad_version + after)
                    result = subprocess.run(command, capture_output=True, text=True)
                    self.assertNotEqual(result.returncode, 0)
                    (root / name).write_text(contents)


class Packaging(unittest.TestCase):
    def test_archives_and_checksums_detect_missing_or_corrupt_assets(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = pathlib.Path(tmp)
            binary = path / 'rproxy'
            binary.write_text('#!/bin/sh\necho rproxy 1.2.3\n')
            binary.chmod(0o755)
            license_file = path / 'LICENSE'
            license_file.write_text('license')
            notices = path / 'THIRD-PARTY-NOTICES.txt'
            notices.write_text('notices')
            dist = path / 'dist'
            for target in TARGETS:
                subprocess.run(['python3', str(SCRIPT), 'package', '1.2.3', target, str(binary), str(license_file), str(notices), str(dist)], check=True)
            dmg = dist / 'rproxy-ui-1.2.3-aarch64-apple-darwin.dmg'
            dmg.write_bytes(b'image' + b'koly' + bytes(508))
            subprocess.run(['python3', str(SCRIPT), 'checksums', '1.2.3', str(dist)], check=True)
            subprocess.run(['python3', str(SCRIPT), 'verify', '1.2.3', str(dist)], check=True)
            intel_dmg = dist / 'rproxy-ui-1.2.3-x86_64-apple-darwin.dmg'
            shutil.copyfile(dmg, intel_dmg)
            self.assertNotEqual(subprocess.run(['python3', str(SCRIPT), 'verify', '1.2.3', str(dist)]).returncode, 0)
            intel_dmg.unlink()
            original = dmg.read_bytes()
            dmg.write_bytes(b'changed' + original[-512:])
            self.assertNotEqual(subprocess.run(['python3', str(SCRIPT), 'verify', '1.2.3', str(dist)]).returncode, 0)
            dmg.unlink()
            self.assertNotEqual(subprocess.run(['python3', str(SCRIPT), 'verify', '1.2.3', str(dist)]).returncode, 0)
            dmg.write_bytes(original)
            archive = dist / 'rproxy-1.2.3-aarch64-apple-darwin.tar.gz'
            archive.write_bytes(b'corrupt')
            self.assertNotEqual(subprocess.run(['python3', str(SCRIPT), 'verify', '1.2.3', str(dist)]).returncode, 0)
            archive.unlink()
            self.assertNotEqual(subprocess.run(['python3', str(SCRIPT), 'checksums', '1.2.3', str(dist)]).returncode, 0)

    def test_rejects_bad_version_and_binary_version(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = pathlib.Path(tmp)
            binary = path / 'rproxy'
            binary.write_text('#!/bin/sh\necho wrong\n')
            binary.chmod(0o755)
            for version in ('v1.2.3', '1.2.3'):
                result = subprocess.run(['python3', str(SCRIPT), 'package', version, TARGETS[0], str(binary), __file__, __file__, tmp])
                self.assertNotEqual(result.returncode, 0)

if __name__ == '__main__':
    unittest.main()
