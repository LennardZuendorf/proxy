#!/usr/bin/env python3
"""Render the Homebrew formula and cask from a release's checksums.

Usage: update-homebrew.py render VERSION SHA256SUMS OUT_DIR [--local]
The caller must first verify the public release assets against SHA256SUMS.
Use --local to install a candidate from the directory containing SHA256SUMS.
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
    expected = {f'rproxy-{version}-{target}.tar.gz' for target in TARGETS}
    expected.update(f'rproxy-ui-{version}-{target}.dmg' for target in TARGETS[:2])
    found = {}
    for line in path.read_text().splitlines():
        match = re.fullmatch(r'([0-9a-f]{64})  ([^/]+)', line)
        if not match or match[2] not in expected or match[2] in found:
            raise ValueError('invalid, unexpected or duplicate checksum entry')
        found[match[2]] = match[1]
    if set(found) != expected:
        raise ValueError('checksum file must list all CLI archives and macOS disk images')
    return found


def formula(version, sums, base):
    def block(target):
        asset = f'rproxy-{version}-{target}.tar.gz'
        return f'      url "{base}/{asset}"\n      sha256 "{sums[asset]}"'
    return f'''class Rproxy < Formula
  desc "Local proxy for AI providers"
  homepage "https://github.com/{OWNER}"
  license "Apache-2.0"

  depends_on "node"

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


def cask(version, sums, base):
    arm, intel = (sums[f'rproxy-ui-{version}-{target}.dmg'] for target in TARGETS[:2])
    return f'''cask "rproxy-ui" do
  arch arm: "aarch64-apple-darwin", intel: "x86_64-apple-darwin"

  version "{version}"
  sha256 arm:   "{arm}",
         intel: "{intel}"

  url "{base}/rproxy-ui-#{{version}}-#{{arch}}.dmg"
  name "rproxy"
  desc "Menu bar controls and status for the rproxy service"
  homepage "https://github.com/{OWNER}"

  depends_on formula: "LennardZuendorf/tap/rproxy"
  depends_on macos: :sequoia

  app "rproxy.app"

  caveats <<~EOS
    Requires rproxy 0.5.0 or later. To update an older Homebrew installation, run:
      brew upgrade LennardZuendorf/tap/rproxy
    This application has no Developer ID signature or Apple notarization.
    If macOS blocks the first launch, use System Settings > Privacy & Security > Open Anyway.
  EOS
end
'''


def render(version, sums_path, out, *, local=False):
    if not VERSION.fullmatch(version):
        raise ValueError('expected a stable MAJOR.MINOR.PATCH version')
    sums = checksums(sums_path, version)
    releases = f'https://github.com/{OWNER}/releases/download'
    formula_base = sums_path.resolve().parent.as_uri() if local else f'{releases}/v{version}'
    cask_base = formula_base if local else f'{releases}/v#{{version}}'
    (out / 'Formula').mkdir(parents=True, exist_ok=True)
    (out / 'Casks').mkdir(parents=True, exist_ok=True)
    (out / 'Formula/rproxy.rb').write_text(formula(version, sums, formula_base))
    (out / 'Casks/rproxy-ui.rb').write_text(cask(version, sums, cask_base))


def main():
    if len(sys.argv) < 5 or sys.argv[1] != 'render' or sys.argv[5:] not in ([], ['--local']):
        raise ValueError(__doc__)
    render(sys.argv[2], Path(sys.argv[3]), Path(sys.argv[4]), local=bool(sys.argv[5:]))


if __name__ == '__main__':
    try:
        main()
    except (ValueError, OSError) as error:
        print(f'update-homebrew: {error}', file=sys.stderr)
        sys.exit(1)
