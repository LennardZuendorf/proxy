# LennardZuendorf/tap

Homebrew tap for LennardZuendorf projects. One tap serves several products; each
package names the project that owns it.

| Package | Install | Owner |
|---|---|---|
| `vibe-kit` (formula) | `brew install LennardZuendorf/tap/vibe-kit` | [LennardZuendorf/vibe](https://github.com/LennardZuendorf/vibe) |
| `shards-cli` (formula) | `brew install LennardZuendorf/tap/shards-cli` | [LennardZuendorf/shards](https://github.com/LennardZuendorf/shards) |
| `shards` (cask, desktop app) | `brew install --cask LennardZuendorf/tap/shards` | [LennardZuendorf/shards](https://github.com/LennardZuendorf/shards) |

The authoritative list is [`packages.json`](packages.json).

## Package notes

**vibe-kit** puts the `vibe` binary on your PATH and installs nothing else. Run `vibe install`
afterwards to wire it into your agents, and `vibe doctor` to see what is connected.
macOS and Linux, x86_64 and arm64.

**shards-cli** installs `shards` and `shards-mcp` with shell completions. It conflicts with
Homebrew's `crystal` formula, which also installs a `shards` executable: choose one before
installing. macOS on x86_64 and arm64; Linux on x86_64 only.
The `shards` cask installs the desktop app and depends on `shards-cli`. It is macOS-only and
requires macOS 13.3 or later. The macOS builds have no Developer ID signature or
notarization; if macOS blocks the first launch, use System Settings → Privacy & Security →
Open Anyway.

Uninstall with `brew uninstall vibe-kit`, `brew uninstall shards-cli` or
`brew uninstall --cask shards`. No uninstall removes a vault or configuration.

## Layout and ownership

- Every package is a file in `Formula/` or `Casks/`, named after its token, and listed in
  `packages.json` with its owning project.
- A project's publisher writes only its own listed files. It never writes `README.md`,
  `packages.json`, `scripts/` or `.github/`; those belong to the tap.
- A formula or cask's `homepage` must name its owning project.
- Stable releases only. A prerelease is never published here, and a publisher never moves the
  tap to an older version.
- Adding a project: add its packages to `packages.json` and the files beside it, then publish
  from that project.

`node scripts/check-tap.mjs check` validates the registry and the layout. CI runs it with the
Ruby syntax, `brew style`, `brew audit` and an install and test of every package on each
runner its platforms name.
