---
type: area
updated: 2026-12-30
code:
  - .github/workflows/release.yml
  - Cargo.toml
  - packaging/homebrew/render
---
# Release

From v0.7.0, a release publishes three `rproxy` CLI archives (Apple Silicon macOS and Linux on ARM64
and x86_64), one Apple Silicon `rproxy-ui` DMG, and one `SHA256SUMS`. The same stable version appears in
the tag and both packages. The app uses ad-hoc signing and requires macOS 15 or later. The tap's
`rproxy-ui` cask installs the app and depends on the `rproxy` formula.

1. Update both Cargo manifests and locks, the Tauri config and the UI npm manifest and lock. Check the
   shared version with `python3 scripts/package-release.py version`.
2. Run the **Release** workflow from the PR branch. A manual run builds and tests all four assets from
   the dispatch commit without publishing. Merge when the candidate and the PR's `ci` check pass.
3. Tag the merged `main` commit `vX.Y.Z` and push the tag. The release plan checks the tag and both
   package versions before building.

## Workflow guarantees

Each native build tests and extracts its CLI archive. The Mac build mounts and checks the app image and runs the
headless menu bar controller against the extracted CLI. Assembly checks the complete asset set and
writes checksums. The Apple Silicon runner installs and removes the candidate cask and its formula dependency.
Only a tag run can publish. It verifies the public downloads and installs the published CLI with
Linuxbrew before dispatching `notify-tap`.

## Tap side

The tap checks out the release tag and runs `packaging/homebrew/render` to generate `Formula/rproxy.rb`
and `Casks/rproxy-ui.rb`. Add the first cask and its registry entry together with the matching formula
update after the release assets are public. Subsequent releases use the shared tap reconciler.
Tap CI validates the rendered digests and checks public installs after merge.

## Verification

```sh
(cd /tmp/rel && shasum -a 256 -c SHA256SUMS)
brew install LennardZuendorf/tap/rproxy
rproxy --version
brew install --cask LennardZuendorf/tap/rproxy-ui  # Apple Silicon macOS
```

If the tap is behind the public release, check the tap's publish run and PR. If a public asset is wrong,
cut a patch release. Published assets are immutable.
