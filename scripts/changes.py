#!/usr/bin/env python3
"""Print which checks the changed files can affect, as name=true|false lines.

changes.py [--all] [--base REF] [--exact]

The diff starts at the merge base of REF (default origin/main) and HEAD, or at REF itself with
--exact (a push). It includes uncommitted and untracked files. The rules name what may be
skipped: an unknown file, an empty or failed comparison, or a missing base runs everything.
"""
import argparse
import os
import subprocess
import sys

PARTS = ('spec', 'lint', 'test', 'macos', 'e2e', 'menu')
EVERYTHING = set(PARTS)
PROSE = {'README.md', 'AGENTS.md', 'CLAUDE.md', 'LICENSE', 'crates/rproxy-menu-bar/README.md',
         'crates/rproxy-menu-bar/ui/SHADCN-LICENSE.md'}
RELEASE = ('packaging/', 'scripts/package-release.py', 'scripts/publish-release.py',
           'scripts/third-party-notices', 'scripts/update-homebrew.py', 'scripts/fixtures/',
           'scripts/test_update_homebrew.py',
           'scripts/test_package_release.py', 'scripts/test_publish_release.py')


def affected(path):
    if path.startswith(('docs/spec/', 'docs/superpowers/')):
        return {'spec'}
    if path == 'assets/brand/icon.svg':  # bundled by the menu bar
        return {'lint', 'test', 'macos', 'menu'}
    if path in PROSE or path.startswith('assets/') or (path.startswith('docs/') and path.endswith('.md')):
        return set()
    if path.startswith('crates/rproxy-menu-bar/'):
        return {'lint', 'test', 'macos', 'menu'}
    if path.startswith('src/'):
        return {'lint', 'test', 'macos', 'e2e'}
    if path.startswith('plugins/'):  # compiled into the binary and loaded by the clients
        return {'lint', 'test', 'e2e'}
    if path.startswith(RELEASE):
        return {'lint', 'test'}
    if path.startswith('tests/integration/'):
        return {'lint', 'test', 'macos'}
    if path.startswith('tests/e2e/'):
        return {'lint', 'e2e'}
    return EVERYTHING


def git(*args):
    return subprocess.run(['git', *args], check=True, capture_output=True, text=True).stdout


def changed(base, exact):
    if not base.strip('0'):
        return None
    try:
        start = base if exact else git('merge-base', base, 'HEAD').strip()
        # --no-renames lists a rename as a deletion and an addition, so both sides count.
        paths = git('diff', '--name-only', '--no-renames', '-z', start)
        paths += git('ls-files', '--others', '--exclude-standard', '-z')
    except (OSError, subprocess.CalledProcessError) as error:
        print(f'changes: cannot compare with {base}: {error}', file=sys.stderr)
        return None
    return [path for path in paths.split('\0') if path]


def plan(paths):
    if not paths:
        return EVERYTHING
    return set().union(*map(affected, paths))


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--all', action='store_true')
    parser.add_argument('--base', default='origin/main')
    parser.add_argument('--exact', action='store_true')
    args = parser.parse_args(argv)
    run = plan(None if args.all else changed(args.base, args.exact))
    lines = ''.join(f'{part}={str(part in run).lower()}\n' for part in PARTS)
    print(lines, end='')
    if os.environ.get('GITHUB_OUTPUT'):
        with open(os.environ['GITHUB_OUTPUT'], 'a') as output:
            output.write(lines)


if __name__ == '__main__':
    main(sys.argv[1:])
