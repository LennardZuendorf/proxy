#!/usr/bin/env python3
"""Create and verify the fixed set of release assets."""
import gzip
import hashlib
import io
import json
import pathlib
import re
import subprocess
import sys
import tarfile
import tomllib

TARGETS = ('aarch64-apple-darwin', 'x86_64-apple-darwin', 'x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu')
MAC_TARGETS = TARGETS[:2]
MEMBERS = ('rproxy', 'LICENSE', 'THIRD-PARTY-NOTICES.txt')
ROOT = pathlib.Path(__file__).resolve().parents[1]


def archive_names(version):
    if not re.fullmatch(r'(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)', version):
        raise ValueError('invalid stable version')
    return [f'rproxy-{version}-{target}.tar.gz' for target in TARGETS]


def digest(path):
    with path.open('rb') as asset:
        return hashlib.file_digest(asset, 'sha256').hexdigest()


def check_versions():
    menu = ROOT / 'crates/rproxy-menu-bar'
    version = tomllib.loads((ROOT / 'Cargo.toml').read_text())['package']['version']
    archive_names(version)
    for crate, directory in [('rproxy', ROOT), ('rproxy-menu-bar', menu)]:
        manifest = tomllib.loads((directory / 'Cargo.toml').read_text())['package']['version']
        locked = next(p['version'] for p in tomllib.loads((directory / 'Cargo.lock').read_text())['package'] if p['name'] == crate)
        if manifest != version or locked != version:
            raise ValueError(f'{crate} manifest and lock versions must match {version}')
    for file in ('tauri.conf.json', 'ui/package.json', 'ui/package-lock.json'):
        data = json.loads((menu / file).read_text())
        versions = [data['version']]
        if file.endswith('package-lock.json'):
            versions.append(data['packages']['']['version'])
        if any(value != version for value in versions):
            raise ValueError(f'{file} version must match {version}')
    print(version)


def check_archive(path):
    with tarfile.open(path, 'r:gz') as archive:
        members = archive.getmembers()
        if [m.name for m in members] != list(MEMBERS) or any(not m.isfile() for m in members):
            raise ValueError(f'invalid archive contents: {path}')
        if not members[0].mode & 0o111 or any(m.size == 0 for m in members):
            raise ValueError(f'invalid archive files: {path}')


def check_dmg(path):
    # Native build jobs mount and inspect the app. Check the UDIF trailer during assembly.
    with path.open('rb') as image:
        if path.stat().st_size <= 512:
            raise ValueError(f'invalid disk image: {path}')
        image.seek(-512, io.SEEK_END)
        if image.read(4) != b'koly':
            raise ValueError(f'invalid disk image: {path}')


def main(args):
    if args == ['version']:
        check_versions()
        return
    command, version = args[:2]
    archives = archive_names(version)
    if command == 'package':
        _, _, target, binary, license_file, notices, directory = args
        if target not in TARGETS:
            raise ValueError('invalid target')
        if subprocess.check_output([binary, '--version'], text=True) != f'rproxy {version}\n':
            raise ValueError('binary version mismatch')
        destination = pathlib.Path(directory)
        destination.mkdir(parents=True, exist_ok=True)
        with (destination / f'rproxy-{version}-{target}.tar.gz').open('wb') as output:
            with gzip.GzipFile(filename='', mode='wb', fileobj=output, mtime=0) as compressed:
                with tarfile.open(fileobj=compressed, mode='w') as archive:
                    for name, source in zip(MEMBERS, (binary, license_file, notices)):
                        data = pathlib.Path(source).read_bytes()
                        if not data:
                            raise ValueError(f'empty file: {source}')
                        entry = tarfile.TarInfo(name)
                        entry.size = len(data)
                        entry.mode = 0o755 if name == 'rproxy' else 0o644
                        archive.addfile(entry, io.BytesIO(data))
    elif command in ('checksums', 'verify'):
        directory = pathlib.Path(args[2])
        images = [f'rproxy-ui-{version}-{target}.dmg' for target in MAC_TARGETS]
        assets = archives + images
        expected = set(assets) | ({'SHA256SUMS'} if command == 'verify' else set())
        if {p.name for p in directory.iterdir()} != expected:
            raise ValueError('release asset set mismatch')
        for name in archives:
            check_archive(directory / name)
        for name in images:
            check_dmg(directory / name)
        sums = ''.join(f'{digest(directory / name)}  {name}\n' for name in assets)
        if command == 'checksums':
            (directory / 'SHA256SUMS').write_text(sums)
        elif (directory / 'SHA256SUMS').read_text() != sums:
            raise ValueError('checksum mismatch')
    else:
        raise ValueError('invalid command')


if __name__ == '__main__':
    try:
        main(sys.argv[1:])
    except (ValueError, OSError, subprocess.SubprocessError, tarfile.TarError, IndexError) as error:
        sys.exit(str(error))
