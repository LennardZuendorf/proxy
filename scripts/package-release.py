#!/usr/bin/env python3
"""Create and verify the fixed set of release assets."""
import gzip
import hashlib
import io
import pathlib
import re
import subprocess
import sys
import tarfile

TARGETS = ('aarch64-apple-darwin', 'x86_64-apple-darwin', 'x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu')
MEMBERS = ('rproxy', 'LICENSE', 'THIRD-PARTY-NOTICES.txt')


def names(version):
    if not re.fullmatch(r'(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)', version):
        raise ValueError('invalid stable version')
    return [f'rproxy-{version}-{target}.tar.gz' for target in TARGETS]


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def check_archive(path):
    with tarfile.open(path, 'r:gz') as archive:
        members = archive.getmembers()
        if [m.name for m in members] != list(MEMBERS) or any(not m.isfile() for m in members):
            raise ValueError(f'invalid archive contents: {path}')
        if not members[0].mode & 0o111 or any(m.size == 0 for m in members):
            raise ValueError(f'invalid archive files: {path}')


def main(args):
    command, version = args[:2]
    archives = names(version)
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
        expected = set(archives) | ({'SHA256SUMS'} if command == 'verify' else set())
        if {p.name for p in directory.iterdir()} != expected:
            raise ValueError('release asset set mismatch')
        for name in archives:
            check_archive(directory / name)
        sums = ''.join(f'{digest(directory / name)}  {name}\n' for name in archives)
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
