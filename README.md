<picture>
  <source media="(prefers-color-scheme: light)" srcset="assets/brand/icon-light.svg">
  <img align="right" src="assets/brand/icon.svg" width="72" height="72" alt="rproxy">
</picture>

# rproxy

rproxy is a local Rust router for coding clients. Its OMP and OpenCode plugins expose your configured model aliases through Meridian or ChatGPT. The client executes tools.

## Install and set up

Install Rust with [Rustup](https://rustup.rs/). Run these commands from this checkout.

```sh
cargo install --path . --locked
rproxy --version
```

Cargo normally installs to `~/.cargo/bin`. Add it to `PATH`. To install from Git once this change is on the default branch, use `cargo install --git https://github.com/LennardZuendorf/proxy --locked rproxy`.

### Homebrew

Once the first stable release is in the tap, install it with Homebrew on macOS
or Linux (arm64 and x86_64).

```sh
brew install LennardZuendorf/tap/rproxy
rproxy --version
```

Use `command -v rproxy` to check which executable runs if you also installed it
with Cargo. The release binaries target macOS 15 or newer and Linux with
glibc 2.39 or newer, starting with Ubuntu 24.04.

Stop an active background process with `rproxy stop` before running
`brew upgrade LennardZuendorf/tap/rproxy` or
`brew uninstall LennardZuendorf/tap/rproxy`. After an upgrade, use
`rproxy start` to resume it. Homebrew leaves settings and credentials in their
existing locations.

### Client plugins

Preview and install the plugin for your client.

```sh
rproxy install omp --dry-run
rproxy install omp
# Or: rproxy install opencode --dry-run
#     rproxy install opencode
```

`rproxy install` without a client can select a detected client interactively. The installer registers the plugin and offers provider setup. You can also run `rproxy provider connect` later, or select `meridian` or `chatgpt` as its argument. Choose catalog models, enter a model ID manually, or skip mappings. Review and confirm the staged changes before saving. For ChatGPT on macOS, sign in with `rproxy login chatgpt`. Credentials remain in Keychain.

A fresh configuration has four unmapped tiers: Ultra (`rproxy/ultra`), Genius (`rproxy/genius`), Responsive (`rproxy/responsive`), and Efficient (`rproxy/efficient`). They appear in the client after mapping. Meridian offers Claude model suggestions during setup. The selected exact model is saved and is not automatically changed by later catalog updates.

Install [Meridian](https://github.com/rynfar/meridian#quick-start), which requires Node.js 22 or newer. Sign in to Claude if needed and start Meridian in a terminal.

```sh
npm install -g @rynfar/meridian
claude login
meridian
```

In another terminal, configure the provider and start the router.

```sh
rproxy provider connect meridian
rproxy start
```

Discovery does not start Meridian. If its catalog is unreachable, start `meridian` directly in another terminal and retry `rproxy provider connect meridian`. You can instead enter a model manually or skip it. The router listens at `127.0.0.1:8788` and uses Meridian at `127.0.0.1:3456`. Set `MERIDIAN_API_KEY` for a protected instance or `PROXY_ADDR` and `MERIDIAN_ADDR` to change addresses.

## Manage aliases

`rproxy aliases` lists saved routes offline. `rproxy models` inspects provider availability and catalogs. Both support `--json`. These commands show common changes.

```sh
rproxy models
rproxy alias set genius --primary meridian/opus --dry-run
rproxy alias set genius --primary meridian/opus
rproxy alias set efficient --primary meridian/haiku
rproxy alias set chatgpt --primary chatgpt/gpt-6.2-sol
rproxy alias set genius --fallback chatgpt/gpt-6.2-sol
rproxy alias set genius --no-fallback
rproxy settings test genius
```

Choose model IDs available on your accounts. A fallback is tried once for capacity or temporary upstream errors before a successful stream starts. Each new request tries the primary again. Mixed-provider aliases use the Responses API and need self-contained history. Provider checkpoints or encrypted reasoning may prevent fallback. An interrupted stream is returned to the client.

This transcript was captured with a fresh temporary configuration using the built CLI.

```text
$ rproxy aliases
ALIAS                PRIMARY                                FALLBACK
efficient            —                                      —
genius               —                                      —
responsive           —                                      —
ultra                —                                      —
$ rproxy alias set genius --primary meridian/opus --dry-run
ALIAS                PRIMARY                                FALLBACK
efficient            —                                      —
genius               meridian/opus                          —
responsive           —                                      —
ultra                —                                      —
$ rproxy alias set genius --primary meridian/opus
ALIAS                PRIMARY                                FALLBACK
efficient            —                                      —
genius               meridian/opus                          —
responsive           —                                      —
ultra                —                                      —
Saved genius.
```

`rproxy settings` provides interactive Add, Edit, Test and static Connect actions. Connect previews OMP, OpenCode v2 or Claude Code configuration. Claude Code uses Anthropic Messages and only receives aliases whose primary and optional fallback both use Meridian. Static configurations need Connect run again and the client restarted after alias or protocol changes. Plugins discover mappings on client reload. Routing changes apply to the next request. Reload the client when a change affects transport or its model list.

Settings live in `~/.config/rproxy/settings.json` (or `$XDG_CONFIG_HOME/rproxy/settings.json`). Existing saved settings are retained on upgrade. If upgrading without a settings file, `GENIUS_MODEL` and `CHATGPT_MODEL` no longer seed routes. Map the desired models explicitly with `rproxy provider connect` or `rproxy alias set`. The configuration stores model names, not credentials.

## Native local plugin installation

For development, link the packages directly from this checkout. Both native plugins require `rproxy` on `PATH`. The `rproxy install` command supplies an absolute executable path. Link OMP with these commands.

```sh
omp plugin link "$PWD/plugins/omp" --scope=user
omp models list
```

For OpenCode v2, add the absolute path to this checkout's `plugins/opencode` directory to the top-level `plugins` array in `opencode.json` or `opencode.jsonc`, then run `opencode --standalone models`. Replace the path in this example with your own.

```json
{"plugins": ["/absolute/path/to/proxy/plugins/opencode"]}
```

The verified OpenCode 2.5.1 host resolves the SDK import without a separate npm install. Both hosts retain legacy static providers alongside the plugin. When linking directly, remove only the old `providers.rproxy` block from the relevant client configuration first, preserving other providers. `rproxy install` migrates recognized legacy generated blocks. OpenCode merges global, project and system configuration layers; if another layer contains an overlapping provider or plugin, the installer names that file so you can remove the entry and retry. Alternatively, keep a static configuration and do not install the plugin.

## Static OMP example

The [static provider example](examples/omp/models.yml) is a user-chosen mapping, not the fresh default. Merge its `rproxy` entry under `providers` in `~/.omp/agent/models.yml`, then configure matching routes. Substitute models available to you.

```sh
rproxy alias set genius --primary meridian/opus
rproxy alias set chatgpt --primary chatgpt/gpt-6.2-sol
omp --model rproxy/genius
# Or: omp --model rproxy/chatgpt
```

Update its `baseUrl` if the listener changes. Copy [icon-512.png](assets/brand/icon-512.png) next to `models.yml` as `rproxy.png` and add `providerIcons: { rproxy: rproxy.png }` to show the icon.

## Service and verification

On macOS and Linux, `rproxy start` launches a background process. Use `rproxy status`, `rproxy stop`, and `rproxy restart` from any terminal. Running `rproxy` without arguments serves in the foreground. An externally started Meridian remains running when rproxy stops.

The integration suites use isolated processes and loopback fixtures.

```sh
cargo test --locked
cargo build --locked
python3 tests/meridian_loopback.py target/debug/rproxy
python3 tests/meridian_lifecycle.py target/debug/rproxy
python3 tests/rig_chatgpt.py target/debug/rproxy
python3 tests/settings_routing.py target/debug/rproxy
python3 tests/background_control.py target/debug/rproxy
python3 tests/aliases_cli.py target/debug/rproxy
python3 tests/provider_setup.py target/debug/rproxy --network
```

With OMP 19.4.11 and OpenCode 2.5.1 available, run the optional host smoke tests. They use temporary homes and loopback fixtures, not real profiles.

```sh
python3 tests/client_plugins.py target/debug/rproxy --installation native
python3 tests/client_plugins.py target/debug/rproxy --installation rproxy
```

## Release for Homebrew

Use the Release workflow's **Run workflow** option with a candidate ref to
build and test the four archives without publishing. For a stable release, tag a
reviewed commit on the public default branch with `v<version>` matching
`Cargo.toml`. CI verifies the assets on GitHub Releases, then the `notify` job
sends a `release` dispatch to `LennardZuendorf/homebrew-tap`. The tap's
reconciler renders the formula with `packaging/homebrew/render`, opens the PR and
auto-merges it; Proxy no longer opens tap PRs. See "How releases arrive" in the
tap README.

`HOMEBREW_TAP_TOKEN` is a fine-grained PAT on `LennardZuendorf/homebrew-tap`
only, with Contents read/write and Pull requests read/write, stored as a Proxy
secret. A missing token or a failed dispatch fails the `notify` job; re-running
that job is the recovery.

## License

rproxy is licensed under the [MIT License](LICENSE). Dependencies have their own licenses. For a distribution, generate their license and notice texts for the target with `python3 scripts/third-party-notices.py --target <rust-target-triple> > THIRD-PARTY-NOTICES.txt` and include the result with the binary. This uses the locked Cargo dependency graph and requires Cargo to have fetched its dependencies.
