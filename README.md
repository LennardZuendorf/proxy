# rproxy

<picture>
  <source media="(prefers-color-scheme: light)" srcset="assets/brand/icon-light.svg">
  <img align="right" src="assets/brand/icon.svg" width="96" height="96" alt="rproxy logo">
</picture>

rproxy is a local Rust router for coding clients. Its OMP, OpenCode, and Pi plugins expose configured model aliases and named routes. The client executes tools.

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
# Or: rproxy install pi --dry-run
#     rproxy install pi
```

`rproxy install` without a client can select a detected client interactively. For plugin clients, the installer registers the package and offers provider setup. You can also run `rproxy provider connect` later, or select `meridian` or `chatgpt` as its argument. Choose catalog models, enter a model ID manually, or skip mappings. Review and confirm the staged changes before saving. For ChatGPT on macOS, sign in with `rproxy login chatgpt`. Credentials remain in Keychain.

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

`rproxy settings` provides interactive Add, Edit, Test and static Connect actions. Connect previews OMP, OpenCode v2 or Claude Code configuration. Claude Code uses Anthropic Messages and only receives aliases whose primary and optional fallback both use Meridian. Static configurations need Connect run again and the client restarted after alias or protocol changes. The OMP, OpenCode, and Pi plugins discover models on startup or client reload. Routing changes apply to the next request. Reload the client when a change affects transport or its model list.

Settings live in `~/.config/rproxy/settings.json` (or `$XDG_CONFIG_HOME/rproxy/settings.json`). Existing saved settings are retained on upgrade. If upgrading without a settings file, `GENIUS_MODEL` and `CHATGPT_MODEL` no longer seed routes. Map the desired models explicitly with `rproxy provider connect` or `rproxy alias set`. The configuration stores model names, not credentials.

### Named routes and quota diagnostics

Named routes can use `ollama-cloud` and `opencode-go` connections in the same settings JSON. Add `connections` and `routes` alongside existing settings. Use the exact model ID advertised by the provider. `key_env` names an environment variable. The defaults are `OLLAMA_API_KEY` and `OPENCODE_API_KEY`. Keep credentials out of the settings file.

```json
{
  "connections": {
    "cloud": {"provider": "ollama-cloud", "key_env": "OLLAMA_API_KEY"},
    "go": {"provider": "opencode-go", "key_env": "OPENCODE_API_KEY"}
  },
  "routes": {
    "coding-cloud": {"preferred": [{"connection": "cloud", "model": "EXACT_MODEL_ID"}]},
    "coding-go": {"preferred": [{"connection": "go", "model": "EXACT_MODEL_ID"}]}
  }
}
```

An `openrouter` connection uses `OPENROUTER_API_KEY` by default. OpenRouter bills every call, so it always needs `"allow_paid": true` on both the connection and the route. `monthly_budget_usd` on the connection stops new requests once the key has spent that much in the calendar month (UTC), and also while the spending cannot be read. Requests already running can overshoot it, so set a limit on the key itself for a hard cap. When OpenRouter reports spent credits or a key limit, the request goes to the next target and the connection counts as exhausted for a minute. OpenRouter stores no responses, so `store: true` and `previous_response_id` are refused.

Targets that cannot carry a request, for example one with an image, are skipped. If no target can carry it, or the session is bound to one that cannot, the request gets a 400 that says why.

The daemon reads the usage of the connections that routes use in the background: Meridian and Ollama Cloud every 60 seconds, OpenCode Go and OpenRouter every 30. A reading older than 120 seconds counts as unknown. Unknown usage does not exclude a Claude or ChatGPT target.

- **Ollama Cloud and OpenCode Go** need `"allow_paid": true` on both the connection and the route, or `"included_only_confirmed": true` on the connection. With the confirmation alone they run only while a current reading shows included allowance left (`allowance_unverified` otherwise). That also holds for a running session: rproxy answers 429 when the allowance is used up, and 503 while there is no current reading.
- **Claude and ChatGPT usage** comes from Meridian 1.83.0 or newer. If Meridian has several profiles of one provider, set `profile` on the connection. Without it, `default` routes run with unknown usage and the other modes exclude the target (`profile_required`). A ChatGPT seat whose plan is used up goes on with purchased credits, so rproxy sends it nothing more unless `allow_paid` is set on both levels or Meridian's credits policy for the seat is `never`. Without a `profile` and with several seats, that applies once no seat has plan usage left, or as soon as a used-up seat has the policy `immediately` or none that rproxy knows, because Meridian may keep that seat first.
- **The built-in ChatGPT login** reports no usage, so it is always unknown.

`quota verify` makes one read-only usage check of a connection, for all five providers, and needs no running server. No provider has been checked against a live account yet. Adding `--inference` tests both inference transports of Ollama Cloud, OpenCode Go or OpenRouter, only against the fixture. Live inference verification is blocked.

```sh
rproxy quota verify cloud --json
rproxy route explain coding-cloud --mode intelligent --json
rproxy route sessions --json
```

`route explain` previews a decision without sending inference or reserving quota. It and `route sessions` require the running daemon. Start it with `rproxy start` first. Modes are `default`, `pinned`, `intelligent`, `saving`, and `spread`. `spread` gives new sessions turns between the targets with healthy or unknown usage, and uses tight ones only when no other is left. A target whose included allowance is used up, with `allow_paid` on both the connection and the route, is `paid`: `default` keeps it in order, `intelligent` and `spread` use it only when nothing else is left, and `saving` never uses it. When every target is exhausted, the request gets a 429 with the earliest known time at which one target's limits have all reset. For a fresh percentage bucket, the policy compares remaining percentage minus current reservations and the window allowance with the mode reserve. The defaults are 10 percentage points for five-hour allowance, 5 for weekly and monthly, 1 for a budget, and reserves of 5 for intelligent and 15 for saving. Missing or stale observations are unknown. If a session cannot move because its history is not portable, start a new session or provide self-contained history.

OMP, OpenCode, and Pi discover named routes and mapped legacy aliases through `rproxy aliases --catalog`. This offline command lists supported transports for each selectable model. A named route takes priority when it shares an ID with a legacy alias. Existing consumers can continue to use `rproxy aliases --json`. Claude Code's picker uses legacy Messages aliases.

OMP 19.6.1 and OpenCode 2.5.1 use smart routing automatically for primary requests on named routes. A fresh session can start a binding. Tool calls and resumed sessions continue on the bound target. Copied forks carry their own coding identity, and auxiliary calls leave the primary binding alone. A bound session keeps its model alias and API protocol. Start a new session to use a different model alias or protocol. Trying to switch within a bound session returns HTTP 409. After a first turn fails upstream, retrying in the same session keeps its provisional target. If a resumed smart session has lost its binding, start a new session. Older gateways still accept coding identity. A transient binding lookup failure can reject a resumed turn with HTTP 409, including on an unmanaged route. When the lookup again identifies the route as unmanaged, the same session can continue with identity alone. If OpenCode cannot read the local session, it reports an error and asks you to retry that turn. Pi sends identity for its matching primary session.

A hosted target becomes eligible after its first successful background catalog refresh. After startup, restart, or adding a connection, a named route with no eligible target can return HTTP 503. A resumed bound session can receive HTTP 409 during that window.

The following tests use loopback fixtures.

```sh
python3 tests/quota_identity.py target/debug/rproxy --fixture
python3 tests/quota_routing.py target/debug/rproxy
python3 tests/smart_quota_routing.py target/debug/rproxy
python3 tests/corrupt_session_store.py target/debug/rproxy
python3 tests/native_quota_routing.py target/debug/rproxy
python3 tests/live_usage.py target/debug/rproxy
python3 tests/smoke_claude_code.py target/debug/rproxy
python3 tests/smoke_omp_opencode.py target/debug/rproxy
```

The native routing fixtures verify a pinned Claude profile and direct ChatGPT workspace using fixture-only flags. `live_usage.py` runs the reads that a real daemon makes, against loopback servers. The two smoke tests run installed clients on macOS with temporary configuration and a sandbox closed to external connections. They cover Messages requests and client-owned Read tool loops.

## Native local plugin installation

For development, link the packages directly from this checkout. Direct links use `rproxy` on `PATH`. The `rproxy install` command supplies an absolute executable path. Link OMP with these commands.

```sh
omp plugin link "$PWD/plugins/omp" --scope=user
omp models list
```

For OpenCode v2, add the absolute path to this checkout's `plugins/opencode` directory to the top-level `plugins` array in `opencode.json` or `opencode.jsonc`, then run `opencode --standalone models`. Replace the path in this example with your own.

```json
{"plugins": ["/absolute/path/to/proxy/plugins/opencode"]}
```

The verified OpenCode 2.5.1 host resolves the SDK import without a separate npm install. Both hosts retain legacy static providers alongside the plugin. When linking directly, remove only the old `providers.rproxy` block from the relevant client configuration first, preserving other providers. `rproxy install` migrates recognized legacy generated blocks. OpenCode merges global, project and system configuration layers; if another layer contains an overlapping provider or plugin, the installer names that file so you can remove the entry and retry. Alternatively, keep a static configuration and do not install the plugin.

For upstream Pi, link the local package with `pi install "$PWD/plugins/pi"` and run `pi --list-models rproxy`. If Pi already loads rproxy from another package path or a static provider entry, the managed installer reports the overlap so you can select the active registration.

## Codex CLI profile

Use a legacy alias with one ChatGPT primary to create an opt-in Responses profile.

```sh
rproxy install codex --dry-run
rproxy install codex
codex --profile rproxy
```

The installer selects an eligible alias and writes a dedicated profile under `CODEX_HOME` or `~/.codex`. Rerun the installer after changing the selected alias or the gateway address. The supported build for this profile is Codex CLI 0.178.0-alpha.5. It passed streaming, a shell-tool round trip, and encrypted reasoning replay through rproxy with an isolated ChatGPT fixture. The profile installer accepts legacy aliases with a single ChatGPT primary and an unshadowed name. Hosted named routes can reject Codex namespace tools, and named Responses routing can reject encrypted reasoning history.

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

**When GitHub Actions is unavailable.** `task verify -- --pr <n>` ([docs/verification.md](docs/verification.md)) runs the gate on the machine that invokes it and publishes `vm/lint`, `vm/tests`, `vm/gateway` and `vm/secret-scan` as commit statuses on a pull request's head SHA. A check that did not run (for example the client-gateway arm without its pinned harnesses) posts `pending`, never `success`.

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

The host smoke tests use temporary homes and loopback fixtures. Named route discovery and tool round trips were verified with OMP 19.6.1, OpenCode 2.5.1, and Pi 1.10.0. The Codex wire fixture uses macOS sandboxing.

```sh
python3 tests/client_plugins.py target/debug/rproxy --installation native
python3 tests/client_plugins.py target/debug/rproxy --installation rproxy
python3 tests/plugin_gateway.py target/debug/rproxy
python3 tests/plugin_session_lifecycle.py target/debug/rproxy
python3 tests/pi_plugin.py target/debug/rproxy --pi "$(command -v pi)"
python3 tests/codex_profile.py target/debug/rproxy --codex "$(command -v codex)"
```

## Release for Homebrew

The full procedure, the workflow's guarantees and its failure modes are in
[`docs/spec/areas/release.md`](docs/spec/areas/release.md). In short:

1. open a PR that changes **only** `Cargo.toml` and `Cargo.lock`;
2. merge it when both CI legs pass;
3. tag the merged commit `v<version>` and push the tag.

The Release workflow builds the four archives, publishes them with
`SHA256SUMS`, installs the Linux arm64 archive with Homebrew as an end-to-end
proof, then calls the tap's shared `notify.yml`, which sends a `release`
dispatch and does not wait for the tap. The tap's reconciler renders
`Formula/rproxy.rb` from the release tag, commits the matching sums fixture
alongside it, and opens its own PR. Proxy never writes to the tap.

Use the Release workflow's **Run workflow** option with a candidate ref to
build and test the four archives without publishing.

`HOMEBREW_TAP_TOKEN` is a fine-grained PAT on `LennardZuendorf/homebrew-tap`
only, with Contents read/write and Pull requests read/write, stored as a Proxy
secret. A missing token or a failed dispatch fails the `notify` job; re-running
that job is the recovery.

The tap's PR still needs one manual approval unless the tap repository stores a
collaborator PAT: the `pr` job pushes as a bot, so its workflow run waits at
`action_required` and auto-merge cannot fire. That gate is described in the spec
under "The one gate that is not automatable from here". Published assets are
never replaced: a broken release gets a new patch version.

## License

rproxy is licensed under the [MIT License](LICENSE). Dependencies have their own licenses. For a distribution, generate their license and notice texts for the target with `python3 scripts/third-party-notices.py --target <rust-target-triple> > THIRD-PARTY-NOTICES.txt` and include the result with the binary. This uses the locked Cargo dependency graph and requires Cargo to have fetched its dependencies.
