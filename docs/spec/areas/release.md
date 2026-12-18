---
type: area
updated: 2026-12-18
code:
  - .github/workflows/release.yml
  - Cargo.toml
  - packaging/homebrew/render
---
# Release

**Contract** — measured end to end for **0.2.0** and **0.3.0**. A release is three artifacts, all or nothing: a tag `vX.Y.Z` on `main` whose `Cargo.toml` reads
`X.Y.Z`; a published release with four archives and a `SHA256SUMS` that verifies against them; `Formula/rproxy.rb`
on the tap at `X.Y.Z` pinning exactly those digests. Missing the third means *published but not installable*,
which `notify` reports rather than leaves silent.

1. **Version PR** — `Cargo.toml` and `Cargo.lock` only: edit the version, then `cargo update -p rproxy`.
   `git diff --stat` must read *2 files, 2 insertions, 2 deletions*; a release PR that also moves a dependency
   is two changes in one hat.
2. **Merge when both legs pass** (`Rust on ubuntu-latest`, `Rust on macos-latest`).
3. **Tag the merged commit**, never a local one or the PR head:
   `git tag -a vX.Y.Z -m "Release X.Y.Z" "$(git rev-parse origin/main)" && git push origin vX.Y.Z`.
   The name must be exactly `vX.Y.Z`; `resolve` compares it with `Cargo.toml` and fails before anything builds.
4. Nothing else — `release.yml` runs on `push: tags ['v*']`. **Run workflow** with a candidate ref builds and
   tests the four archives without publishing.

## Workflow guarantees

`resolve` (tag agrees with `Cargo.toml`) → `build` ×4 (`aarch64-apple-darwin`, `x86_64-apple-darwin`,
`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, each running `cargo test` and `--release --locked`) →
`assemble` → `publish` (release plus **verification of the public downloads**) → `brew-linux-arm` (installs the
published archive with Homebrew: the one end-to-end install proof) → `notify` (the tap's `notify.yml@main`,
dispatch only). It needs `publish` **and** `brew-linux-arm`: a release that cannot be installed is not announced.

## Tap side

`plan` (render when the release is newer, close when not) → `render` (checks out **the release tag**, runs
`packaging/homebrew/render`, writes only `Formula/rproxy.rb`, refuses an ambiguous `SHA256SUMS`) → `pr` (commits
the formula **and** `scripts/fixtures/sums/proxy-<version>.txt` from the release's sums, opens `publish/proxy`)
→ `close` (retires superseded heads). The fixture travels in the commit because the tap's suite pins every
committed formula to the sums it was rendered from.

**The one gate that is not automatable from here.** The `pr` job pushes as `github-actions[bot]` (the tap stores
no PAT), so GitHub holds that PR's run at `action_required` with zero check-runs and auto-merge cannot fire:
every release costs one manual approve-and-merge until the tap stores a collaborator PAT.
## Verification

```sh
(cd /tmp/rel && sha256sum -c SHA256SUMS)                       # 4 × OK
gh api repos/LennardZuendorf/homebrew-tap/contents/Formula/rproxy.rb --jq .content | base64 -d | grep -c vX.Y.Z
brew install LennardZuendorf/tap/rproxy && rproxy --version   # rproxy X.Y.Z
```

Counting URLs is a **content** check; a formula that merely says the right version proves nothing.
## Failure modes

- `resolve` fails → the tag is off the PR head or the version PR is unmerged: delete it, merge, re-tag the merge.
- a job is **cancelled**, not failed → hosted arm64 starvation: re-run it once.
- `notify` fails, token unset → add the fine-grained PAT here, then re-run that job.
- release published, formula unchanged → the tap's run is `action_required`: approve it, merge its PR.
- `brew install` 404s → assets were replaced after publication: they are immutable, so cut a patch.
