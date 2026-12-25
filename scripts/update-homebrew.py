#!/usr/bin/env python3
"""Render the Homebrew formula from a release's checksums.

Usage: update-homebrew.py render VERSION SHA256SUMS OUT_DIR  (writes only OUT_DIR/Formula/rproxy.rb)
The caller must first verify the public release assets against SHA256SUMS.
"""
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


def main():
    if len(sys.argv) != 5 or sys.argv[1] != 'render':
        raise ValueError(__doc__)
    render(sys.argv[2], Path(sys.argv[3]), Path(sys.argv[4]))


if __name__ == '__main__':
    try:
        main()
    except (ValueError, OSError) as error:
        print(f'update-homebrew: {error}', file=sys.stderr)
        sys.exit(1)
