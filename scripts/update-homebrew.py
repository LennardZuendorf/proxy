#!/usr/bin/env python3
"""Stage a tap bootstrap or formula update from verified release checksums.

Usage: update-homebrew.py {bootstrap,update} VERSION SHA256SUMS TAP_DIRECTORY
       update-homebrew.py render VERSION SHA256SUMS OUT_DIR  (writes only OUT_DIR/Formula/rproxy.rb)
The caller must first verify the public release assets against SHA256SUMS.
"""
import json
from pathlib import Path
import re
import sys

TARGETS = (
    'aarch64-apple-darwin', 'x86_64-apple-darwin',
    'aarch64-unknown-linux-gnu', 'x86_64-unknown-linux-gnu',
)
OWNER = 'LennardZuendorf/proxy'
VERSION = re.compile(r'(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\Z')


def checksums(path, version):
    expected = {f'rproxy-{version}-{target}.tar.gz': target for target in TARGETS}
    found = {}
    for line in path.read_text().splitlines():
        match = re.fullmatch(r'([0-9a-f]{64})  ([^/]+)', line)
        if not match or match[2] not in expected or match[2] in found:
            raise ValueError('invalid, unexpected or duplicate checksum entry')
        found[match[2]] = match[1]
    if set(found) != set(expected):
        raise ValueError('checksum file must list exactly the four release archives')
    return {target: found[name] for name, target in expected.items()}


def formula(version, sums):
    def block(target):
        url = f'https://github.com/{OWNER}/releases/download/v{version}/rproxy-{version}-{target}.tar.gz'
        return f'      url "{url}"\n      sha256 "{sums[target]}"'
    return f'''class Rproxy < Formula
  desc "Local proxy for AI providers"
  homepage "https://github.com/{OWNER}"
  license "MIT"

  on_macos do
    depends_on macos: :sequoia

    on_arm do
{block(TARGETS[0])}
    end
    on_intel do
{block(TARGETS[1])}
    end
  end
  on_linux do
    on_arm do
{block(TARGETS[2])}
    end
    on_intel do
{block(TARGETS[3])}
    end
  end

  def install
    bin.install "rproxy"
    pkgshare.install "LICENSE", "THIRD-PARTY-NOTICES.txt"
  end

  test do
    assert_equal "rproxy #{{version}}", shell_output("#{{bin}}/rproxy --version").strip
  end
end
'''


def render(version, sums_path, out):
    if not VERSION.fullmatch(version):
        raise ValueError('expected a stable MAJOR.MINOR.PATCH version')
    generated = formula(version, checksums(sums_path, version))
    (out / 'Formula').mkdir(parents=True, exist_ok=True)
    (out / 'Formula/rproxy.rb').write_text(generated)
    return 'rendered'


def run(mode, version, sums_path, tap):
    if mode == 'render':
        return render(version, sums_path, tap)
    if mode not in ('bootstrap', 'update') or not VERSION.fullmatch(version):
        raise ValueError('expected bootstrap or update and a stable MAJOR.MINOR.PATCH version')
    sums = checksums(sums_path, version)
    generated = formula(version, sums)
    registry_path = tap / 'packages.json'
    registry_text = registry_path.read_text()
    registry = json.loads(registry_text)
    entries = [p for p in registry['packages'] if p.get('token') == 'rproxy']
    formula_path = tap / 'Formula/rproxy.rb'
    if mode == 'bootstrap':
        if entries or formula_path.exists():
            raise ValueError('rproxy is already registered or its formula exists')
        readme_path = tap / 'README.md'
        readme = readme_path.read_text()
        marker = '\nThe authoritative list is '
        if readme.count(marker) != 1:
            raise ValueError('tap README package table is not recognized')
        row = '| `rproxy` (formula) | `brew install LennardZuendorf/tap/rproxy` | [LennardZuendorf/proxy](https://github.com/LennardZuendorf/proxy) |\n'
        readme = readme.replace(marker, row + marker)
        entry = {'token': 'rproxy', 'type': 'formula', 'project': OWNER, 'platforms': ['macos', 'linux']}
        registry['packages'].append(entry)
        row = '''    {
      "token": "rproxy",
      "type": "formula",
      "project": "LennardZuendorf/proxy",
      "platforms": ["macos", "linux"]
    }'''
        updated, count = re.subn(r'(\n    }\s*)(\n  ]\s*\n})', lambda m: m[1].rstrip() + ',\n' + row + m[2], registry_text, count=1)
        if count != 1 or json.loads(updated) != registry:
            raise ValueError('tap registry formatting is not recognized')
        formula_path.write_text(generated)
        registry_path.write_text(updated)
        readme_path.write_text(readme)
        return 'changed'
    if len(entries) != 1 or entries[0].get('project') != OWNER or entries[0].get('type') != 'formula':
        raise ValueError('registry does not assign the rproxy formula to LennardZuendorf/proxy')
    current = formula_path.read_text()
    pairs = re.findall(r'^\s*url "([^"]+)"\s*\n\s*sha256 "([0-9a-f]{64})"$', current, re.MULTILINE)
    versions = set()
    assets = {}
    for url, digest in pairs:
        match = re.fullmatch(r'https://github\.com/LennardZuendorf/proxy/releases/download/v([^/]+)/rproxy-\1-(aarch64-apple-darwin|x86_64-apple-darwin|aarch64-unknown-linux-gnu|x86_64-unknown-linux-gnu)\.tar\.gz', url)
        if not match or not VERSION.fullmatch(match[1]):
            raise ValueError('existing formula has an unexpected URL')
        versions.add(match[1])
        assets[match[2]] = (url, digest)
    if len(pairs) != 4 or len(assets) != 4 or len(versions) != 1:
        raise ValueError('existing formula does not contain one stable release')
    old = versions.pop()
    if tuple(map(int, version.split('.'))) < tuple(map(int, old.split('.'))):
        return 'older'
    if version == old:
        expected = {target: (f'https://github.com/{OWNER}/releases/download/v{version}/rproxy-{version}-{target}.tar.gz', sums[target]) for target in TARGETS}
        if assets != expected:
            raise ValueError('same-version URL or checksum drift')
        return 'unchanged'
    formula_path.write_text(generated)
    return 'changed'


def main():
    if len(sys.argv) != 5:
        raise ValueError(__doc__)
    print(run(sys.argv[1], sys.argv[2], Path(sys.argv[3]), Path(sys.argv[4])))


if __name__ == '__main__':
    try:
        main()
    except (ValueError, KeyError, OSError, json.JSONDecodeError) as error:
        print(f'update-homebrew: {error}', file=sys.stderr)
        sys.exit(1)
