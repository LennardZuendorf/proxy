#!/usr/bin/env python3
"""Resume a draft release without replacing existing assets."""
import json
import os
import pathlib
import subprocess
import sys
import tempfile


def gh(*args, check=True):
    return subprocess.run(['gh', *args], text=True, capture_output=True, check=check)


def main(tag, version, directory):
    dist = pathlib.Path(directory).resolve()
    subprocess.run(['python3', 'scripts/package-release.py', 'verify', version, str(dist)], check=True)
    expected = {p.name for p in dist.iterdir()}
    result = gh('release', 'view', tag, '--json', 'tagName,isDraft,assets', check=False)
    if result.returncode:
        if 'HTTP 404' not in result.stderr and result.stderr.strip() != 'release not found':
            raise RuntimeError(result.stderr)
        gh('release', 'create', tag, '--verify-tag', '--draft', '--title', tag)
        result = gh('release', 'view', tag, '--json', 'tagName,isDraft,assets')
    release = json.loads(result.stdout)
    if release['tagName'] != tag:
        raise ValueError('release tag mismatch')
    assets = [asset['name'] for asset in release['assets']]
    if len(assets) != len(set(assets)) or not set(assets) <= expected:
        raise ValueError('unexpected release assets')
    with tempfile.TemporaryDirectory() as tmp:
        if assets:
            gh('release', 'download', tag, '--dir', tmp)
            for name in assets:
                if (pathlib.Path(tmp) / name).read_bytes() != (dist / name).read_bytes():
                    raise ValueError(f'conflicting release asset: {name}')
        missing = expected - set(assets)
        if missing and not release['isDraft']:
            raise ValueError('published release is missing assets')
        if missing:
            gh('release', 'upload', tag, *(str(dist / name) for name in sorted(missing)))
        result = gh('release', 'view', tag, '--json', 'tagName,isDraft,assets')
        current = json.loads(result.stdout)
        if current['tagName'] != tag or {a['name'] for a in current['assets']} != expected or len(current['assets']) != len(expected):
            raise ValueError('release asset set mismatch')
        # Download again after uploads so publication depends on the hosted bytes.
        with tempfile.TemporaryDirectory() as verified:
            gh('release', 'download', tag, '--dir', verified)
            for name in expected:
                if (pathlib.Path(verified) / name).read_bytes() != (dist / name).read_bytes():
                    raise ValueError(f'hosted asset mismatch: {name}')
        if current['isDraft']:
            gh('release', 'edit', tag, '--draft=false')
    # curl receives no GitHub credentials. A private or incomplete release fails here.
    repo = os.environ['GITHUB_REPOSITORY']
    with tempfile.TemporaryDirectory() as public:
        for name in expected:
            url = f'https://github.com/{repo}/releases/download/{tag}/{name}'
            subprocess.run(['curl', '--fail', '--location', '--silent', '--show-error', '--output', str(pathlib.Path(public) / name), url], check=True, env={k: v for k, v in os.environ.items() if k not in ('GH_TOKEN', 'GITHUB_TOKEN')})
        subprocess.run(['python3', 'scripts/package-release.py', 'verify', version, public], check=True)
        for name in expected:
            if (pathlib.Path(public) / name).read_bytes() != (dist / name).read_bytes():
                raise ValueError(f'public asset mismatch: {name}')


if __name__ == '__main__':
    try:
        main(*sys.argv[1:])
    except (ValueError, RuntimeError, OSError, subprocess.SubprocessError, KeyError) as error:
        sys.exit(str(error))
