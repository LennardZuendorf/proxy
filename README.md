# rproxy

<picture>
  <source media="(prefers-color-scheme: light)" srcset="assets/brand/icon-light.svg">
  <img src="assets/brand/icon.svg" width="72" height="72" alt="rproxy">
</picture>

rproxy is a local Rust router for coding clients. Pick `rproxy/genius` in Oh My Pi (OMP) for Claude through Meridian, or `rproxy/chatgpt` for your ChatGPT subscription. OMP executes the tools.

## Install rproxy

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

From this checkout, install the binary with Cargo. [Rustup](https://rustup.rs/) selects the Rust version pinned in `rust-toolchain.toml`.

```sh
cargo install --path . --locked
rproxy --version
```

Cargo installs to `~/.cargo/bin` by default. Include that directory in your shell's `PATH`. To install directly from Git once this change is on the default branch, use `cargo install --git https://github.com/LennardZuendorf/proxy --locked rproxy`.

## Settings and background service

```sh
rproxy start
rproxy settings
```

On macOS and Linux, `start` launches a separate background process. Use `rproxy status`, `rproxy stop` and `rproxy restart` from any terminal. Running `rproxy` without arguments still serves in the foreground. An externally started Meridian instance remains running when rproxy stops.

**Add** or **Edit** gives an alias one primary provider/model and an optional fallback. Select a model from the catalog or enter its ID. **Test** sends a short live inference request, waits for a completed text reply, and displays the provider and model that served it.

**Connect** previews a change to OMP, OpenCode v2 or Claude Code and asks before applying. Re-run Connect after changing an alias or its protocol, then restart the client. OMP and OpenCode can use both providers. Claude Code uses Anthropic Messages and only receives aliases whose primary and optional fallback both use Meridian. Its preview includes the user-wide gateway URL and default model changes.

The menu and CLI share `~/.config/rproxy/settings.json` (or `$XDG_CONFIG_HOME/rproxy/settings.json`). Edits apply to the next request. Opening settings creates the file with the existing default aliases. `GENIUS_MODEL` and `CHATGPT_MODEL` seed these defaults until the file is saved. The configuration contains model names; credentials stay in their existing stores.

For example, set up and test a coding alias with a ChatGPT fallback:

```sh
rproxy settings set coding meridian/auto chatgpt/gpt-6.2-sol
rproxy settings list
rproxy settings test coding
```

`meridian/auto` picks the first advertised Opus. A fallback is attempted once for a capacity or temporary upstream error before a successful stream starts. Each new request tries the primary again. Mixed-provider aliases use the Responses API and require self-contained conversation history. Provider-specific checkpoints and encrypted reasoning can prevent a fallback. An interrupted stream is returned to the calling client.

## Start rproxy and connect OMP

1. Install Meridian on your PATH and sign in to Claude if needed. Meridian requires Node.js 22 or newer. [Meridian installation](https://github.com/rynfar/meridian#quick-start)

   ```sh
   npm install -g @rynfar/meridian
   claude login
   ```

2. Start the router from any directory.

   ```sh
   rproxy
   ```

   The router listens at `127.0.0.1:8788` and uses Meridian at `127.0.0.1:3456`. If Meridian is already running, the router attaches to it. Ctrl-C stops the router and any Meridian process it started. Use `rproxy settings` to select a specific model. Set `MERIDIAN_API_KEY` for a protected Meridian instance or `PROXY_ADDR` and `MERIDIAN_ADDR` for different loopback addresses.

3. In a second terminal at the repo root, try the [OMP provider configuration](examples/omp/models.yml) in a temporary profile. For everyday use, merge the `rproxy` entry under `providers` in `~/.omp/agent/models.yml`. If you change the listener port, update `baseUrl` as well.

   ```sh
   smoke_dir=$(mktemp -d)
   mkdir "$smoke_dir/agent" "$smoke_dir/work"
   cp examples/omp/models.yml "$smoke_dir/agent/models.yml"
   uuidgen > "$smoke_dir/work/marker.txt"
   PI_CODING_AGENT_DIR="$smoke_dir/agent" omp --cwd "$smoke_dir/work" --model rproxy/genius --offline --no-title --no-tools --tools read
   ```

4. Ask **Use the read tool on marker.txt and tell me the marker.** Verify that OMP shows a read tool call and that its answer matches the file. In the same conversation ask **What marker did you read earlier? Answer from this conversation.** In Meridian's request logs, verify that the main follow-up shows `lineage=continuation` without `replay=`. Start a fresh OMP session and check that Meridian creates a new lineage. Cache-read tokens alone cannot distinguish SDK continuation from history replay. [Meridian session diagnostics](https://github.com/rynfar/meridian/blob/main/docs/configuration.md#reading-the-log)

### ChatGPT in OMP

The same local provider exposes `chatgpt` over the Responses API. On macOS, sign in once with `rproxy login chatgpt` (from a source checkout, `cargo run --locked -- login chatgpt`). Complete Rig's ChatGPT sign-in in your browser. The proxy uses macOS Keychain for this account.

Start the router normally, merge the [two-model provider example](examples/omp/models.yml) into your OMP profile and launch:

```sh
omp --model rproxy/chatgpt
```

Use **Edit** in `rproxy settings` to pin a model available on your ChatGPT plan.

### Show the rproxy icon in OMP

Copy [icon-512.png](assets/brand/icon-512.png) next to your active OMP `models.yml` as `rproxy.png`. Add the icon mapping at the top level, alongside `providers`:

```yaml
providerIcons:
  rproxy: rproxy.png
```

### Verify the Rust proxy locally

Run the Rust unit tests and the Python 3 integration suites. The suites use isolated proxy processes and loopback HTTP fixtures to check streaming, tool calls, session identity, routing and service control.

```sh
cargo test --locked
cargo build --locked
python3 tests/meridian_loopback.py target/debug/rproxy
python3 tests/meridian_lifecycle.py target/debug/rproxy
python3 tests/rig_chatgpt.py target/debug/rproxy
python3 tests/settings_routing.py target/debug/rproxy
python3 tests/background_control.py target/debug/rproxy
```

## Release for Homebrew

Use the Release workflow's **Run workflow** option with a candidate ref to
build and test the four archives without publishing. For a stable release, tag a
reviewed commit on the public default branch with `v<version>` matching
`Cargo.toml`. CI verifies the assets on GitHub Releases and proposes the tap
PR. Configure `HOMEBREW_TAP_TOKEN` on Proxy with Contents and Pull requests
write access to `LennardZuendorf/homebrew-tap`. Rerun the failed job to resume
an interrupted release or tap update with the same candidate assets.

## License

rproxy is licensed under the [MIT License](LICENSE). Dependencies have their own licenses. For a distribution, generate their license and notice texts for the target with `python3 scripts/third-party-notices.py --target <rust-target-triple> > THIRD-PARTY-NOTICES.txt` and include the result with the binary. This uses the locked Cargo dependency graph and requires Cargo to have fetched its dependencies.
