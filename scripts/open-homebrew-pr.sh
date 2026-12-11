#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 3 ]]; then
  echo "usage: $0 VERSION VERIFIED_SHA256SUMS TAP_CHECKOUT" >&2
  exit 2
fi

version=$1
sums=$(realpath "$2")
tap=$(realpath "$3")
script_dir=$(cd "$(dirname "$0")" && pwd)
repo=LennardZuendorf/homebrew-tap
branch="release/rproxy-$version"
formula=Formula/rproxy.rb

if [[ -n $(git -C "$tap" status --porcelain) ]]; then
  echo "The tap checkout must be clean." >&2
  exit 1
fi

mode=bootstrap
expected_files=("$formula" README.md packages.json)
if [[ -f "$tap/$formula" ]]; then
  mode=update
  expected_files=("$formula")
fi

result=$(python3 "$script_dir/update-homebrew.py" "$mode" "$version" "$sums" "$tap")
case "$result" in
  older|unchanged)
    printf 'Tap update skipped (%s).\n' "$result"
    exit 0
    ;;
  changed) ;;
  *)
    printf 'Unexpected tap updater result: %s\n' "$result" >&2
    exit 1
    ;;
esac

cd "$tap"
git add -- "${expected_files[@]}"
expected=$(printf '%s\n' "${expected_files[@]}" | LC_ALL=C sort)
if [[ $(git diff --cached --name-only) != "$expected" ]] ||
   [[ -n $(git ls-files --others --exclude-standard) ]] ||
   ! git diff --quiet; then
  echo "The tap updater changed an unexpected set of files." >&2
  exit 1
fi
git diff --cached --check
node scripts/check-tap.mjs check
ruby -c "$formula"

remote_branch=$(git ls-remote --heads origin "refs/heads/$branch")
if [[ -n "$remote_branch" ]]; then
  git fetch --no-tags origin "refs/heads/$branch"
  # A previous attempt may have pushed the branch before creating the PR.
  # Reuse it only when the branch has the expected file scope and contents.
  if [[ $(git diff --name-only HEAD...FETCH_HEAD) != "$expected" ]] ||
     ! git diff --cached --quiet FETCH_HEAD -- "${expected_files[@]}"; then
    echo "The existing tap branch differs from the verified release." >&2
    exit 1
  fi
else
  git -c user.name='github-actions[bot]' \
      -c user.email='41898282+github-actions[bot]@users.noreply.github.com' \
      commit -m "chore: release rproxy $version"
  git push origin "HEAD:refs/heads/$branch"
fi

existing=$(gh pr list --repo "$repo" --base main --head "$branch" \
  --state open --json url --jq '.[0].url // empty')
if [[ -n "$existing" ]]; then
  printf '%s\n' "$existing"
else
  gh pr create --repo "$repo" --base main --head "$branch" \
    --title "chore: release rproxy $version" \
    --body "Install rproxy $version from the verified stable release at https://github.com/LennardZuendorf/proxy/releases/tag/v$version. Merge after tap CI passes and the change is current with main."
fi
