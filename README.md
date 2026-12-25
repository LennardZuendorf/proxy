# rproxy

<picture>
  <source media="(prefers-color-scheme: light)" srcset="assets/brand/icon-light.svg">
  <img align="right" src="assets/brand/icon.svg" width="96" height="96" alt="rproxy logo">
</picture>

rproxy is a local Rust router for coding clients. Its OMP, OpenCode, and Pi plugins expose the routes you configure, each with one or more models behind it. The client executes tools.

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

`rproxy install` without a client can select a detected client interactively. For plugin clients, the installer registers the package and offers provider setup. You can also run `rproxy provider connect` later, or select `meridian` or `chatgpt` as its argument. Choose catalog models, enter a model ID manually, or skip this. Review and confirm the staged changes before saving. For ChatGPT on macOS, sign in with `rproxy login chatgpt`. Credentials remain in Keychain.

A fresh configuration has four tiers, strongest first: Genius (`rproxy/genius`), Smart (`rproxy/smart`), Responsive (`rproxy/responsive`) and Efficient (`rproxy/efficient`). Each appears in the client once it has a model. For Meridian, setup suggests Fable, Opus, Sonnet and Haiku in that order. The model you select is saved, and later catalog updates do not change it.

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

## Routes

A client selects a route by name, for example `rproxy/genius`. A route lists one or more targets, and a target is a model on a connection. A connection is an account at a provider: `meridian`, `chatgpt`, `ollama-cloud`, `opencode-go` or `openrouter`.

Settings live in `~/.config/rproxy/settings.json`, or in `$XDG_CONFIG_HOME/rproxy/settings.json`. You can write the file by hand or let commands write it. This example tries Fable first and OpenRouter second for Genius, and spreads Smart over two subscriptions.

```json
{
  "version": 1,
  "mode": "default",
  "connections": {
    "meridian": {"provider": "meridian"},
    "router": {"provider": "openrouter", "allow_paid": true, "monthly_budget_usd": 20}
  },
  "routes": {
    "genius": {
      "allow_paid": true,
      "targets": [
        {"connection": "meridian", "model": "fable"},
        {"connection": "router", "model": "vendor/model"}
      ]
    },
    "smart": {
      "mode": "spread",
      "targets": [
        {"connection": "meridian", "model": "opus", "weight": 3},
        {"connection": "meridian", "model": "gpt-6.2-sol", "reserve": 20}
      ]
    },
    "responsive": {"targets": []},
    "efficient": {"targets": []}
  }
}
```

With no settings file yet, these commands write the same settings. Commands with `--allow-paid` ask before they save.

```sh
rproxy connection add meridian meridian
rproxy connection add router openrouter --allow-paid --monthly-budget-usd 20
rproxy route set genius --target meridian/fable --target router/vendor/model --allow-paid
rproxy route set smart --mode spread
rproxy route target add smart meridian/opus --weight 3
rproxy route target add smart meridian/gpt-6.2-sol --reserve 20
```

Replace the models with ones your accounts have. `rproxy models` lists those of Meridian and ChatGPT. The first slash separates the connection from the model, so OpenRouter IDs keep theirs. Keys stay out of the file: `ollama-cloud`, `opencode-go` and `openrouter` read `OLLAMA_API_KEY`, `OPENCODE_API_KEY` and `OPENROUTER_API_KEY` from the environment of the server, or the variable that `key_env` names.

These commands check and change the result. Add `--dry-run` to a change to preview it, and `--help` to see every flag.

```sh
rproxy settings validate
rproxy route list
rproxy route show genius
rproxy route target move genius 2 1 --dry-run
rproxy settings test genius
```

`settings test` sends one short request through the running server, which counts toward your usage. `rproxy alias set` remains as a shortcut for routes with at most two targets, and `rproxy settings` opens a menu.

Only the four tiers may have no targets, and clients do not show them until they do. A route speaks Anthropic Messages if all its targets do. ChatGPT models speak only the Responses API, so one of them makes the whole route a Responses route. Claude Code needs Messages, so it cannot use `smart` above.

Connect in `rproxy settings` previews and writes a static configuration for OMP, OpenCode v2 or Claude Code. Run it again and restart the client after you add or remove a route or change its API. The plugins read the routes when the client starts or reloads.

### Modes

A mode decides which target a new session gets.

| Mode | Choice |
|---|---|
| `default` | The first target that is not used up, in your order |
| `intelligent` | The first target with enough usage left, then one that is nearly used up, then one with unknown usage |
| `spread` | Turns by `weight` between targets with enough or unknown usage. Those nearly used up come only when no other is left |
| `saving` | The first target with enough usage left from the route's `saving` list, or from `targets` without one. If there is none, a new session is refused |
| `pinned` | The only target of the route, without fallback |

```sh
rproxy mode
rproxy mode intelligent
rproxy route set smart --mode inherit
rproxy route explain genius --mode intelligent
```

`rproxy mode` sets the mode of every route that has none of its own, and `inherit` removes a route's own mode. After an upgrade from 0.3.0 every tier has its own `default`, so `rproxy mode intelligent` changes the tiers only if you answer yes to its question or add `--all`. `route explain` asks the running server what a new session would get and why, without sending anything to a model.

A target is nearly used up when a new session would cut into its reserve. rproxy expects a session to use 10% of a five-hour window, 5% of a weekly or monthly one and 1% of a budget, and keeps 5% free, or 15% in `saving`. `reserve` on a target replaces that reserve, and `rproxy route set` has flags for the other values.

**Sessions.** OMP and OpenCode with their plugins, Pi and Claude Code tell rproxy which session a request belongs to. Outside `default`, a session keeps its target, even when that is used up, and changes to modes and routes affect new sessions. OMP and OpenCode need a new session if you remove that target from the route, or to switch to another route or API. In `default`, every request starts again from the first target, so a changed route also applies to running sessions. When such a route gets another mode, a running session stays with the target that answered last. A session that was bound under another mode keeps its target when the route goes back to `default`. Requests without a session, for example from Codex, follow the target order whatever the mode, and never use the `saving` list.

**Fallback.** On a 429, 500, 502, 503, 504 or 529, a failed connection or spent OpenRouter credits, rproxy tries the other targets, each at most once. It stops once output has started, and outside `default` a session can move only until a target has answered it. A request also stays where it is if its history cannot move, for example with encrypted reasoning, or with tool calls in Messages history when the next target has another provider. Targets that cannot carry a request, for example because of an image or a stored response, are skipped. If none can, the client gets a 400 that says why.

In `default`, a session whose history cannot move goes on at the target that last answered it if the first target is used up, cannot be used or fails. That target must still be on the route, and paid use needs the same consent as always.

### Usage and paid use

The server reads usage in the background: Meridian and Ollama Cloud every 60 seconds, OpenCode Go and OpenRouter every 30. A reading older than 120 seconds counts as unknown. `rproxy quota` shows what it last read.

If a request could cost extra, set `allow_paid` on **both** the connection and the route to permit it. The server checks again before each send, including fallback and session resume.

- **ChatGPT through Meridian** can use purchased credits. Without both permissions, rproxy must pin the request to a specific seat. It needs a fresh report showing included usage left in both the five-hour and weekly windows and any applicable model window, or a current `creditsPolicy` of `never`. A missing, stale or failed read cannot establish a balance. This also applies to 0.3.0 aliases and the first request after a restart. Wait for a refresh or run `rproxy route explain NAME` if you see `allowance_unverified`.
- **Several accounts in Meridian.** Set a profile on each connection, for example `rproxy connection add work meridian --profile work`. With one reported seat rproxy can pin it automatically. With several, modes other than `default` require a profile. In `default`, an unpinned GPT request needs both paid permissions because a report can omit an exhausted seat.
- **Claude through Meridian** can still run with unknown usage in `default`, `intelligent` and `spread`. Use Meridian 1.83.0 or newer for ChatGPT usage. A new identified session in `saving` needs healthy usage.
- **The built-in ChatGPT login** reports no usage, so it is always unknown, and `saving` never chooses it.
- **Ollama Cloud and OpenCode Go** also work without `allow_paid` if you confirm with `--included-only-confirmed` on the connection that the account cannot bill beyond its allowance. rproxy then uses them only while a fresh reading shows allowance left.
- **OpenRouter** costs money on every call, so it always needs `allow_paid` on both. `monthly_budget_usd` stops requests once the key has spent that much in the calendar month (UTC), or while spending cannot be read. It goes by the last reading, so it can overshoot slightly. The limit you set on the key at OpenRouter is the hard cap.

If you allow paid use, a target whose included allowance is used up keeps its place in `default`, comes last in `intelligent` and `spread`, and is not chosen for a new session in `saving`. A running session stays on its target in every mode but `default`, so it can start to cost money there if you allowed paid use on both. A request without a session follows the target order, so it may use that target even on a `saving` route. OpenRouter has no included allowance. While its budget lasts it counts as a target with enough usage, so `intelligent` and `spread` treat it like a subscription with plenty left, and `saving` can choose it too. To use it only as a last resort, put it last on a `default` route.

**When rproxy refuses.**

- A 429 that says every target is exhausted comes from rproxy. The targets are used up, or the request would cost money you did not allow. It names the earliest reset if that is known.
- A 503 means that no target can be used now. This also happens for a short time after a restart or a new connection, while model lists, usage or accounts are being read. A running session can get it although other targets are ready, because it waits for its own target. Wait a few seconds and retry. If it stays, `rproxy route explain` shows the reason.
- A 409 means that the session cannot go on, for example because its target was removed or its route changed. If a retry gives it again, start a new session.

### Check a provider

No provider has been checked against a live account yet. `quota verify` makes one read-only usage request with the keys in your shell. It needs no running server and sends nothing to a model.

| Provider | Live check | Command |
|---|---|---|
| Claude through Meridian | not yet checked | `rproxy quota verify meridian --json` |
| ChatGPT through Meridian | not yet checked | `rproxy quota verify meridian --json` |
| Ollama Cloud | not yet checked | `rproxy quota verify ollama-cloud --json` |
| OpenCode Go | not yet checked | `rproxy quota verify opencode-go --json` |
| OpenRouter | not yet checked | `rproxy quota verify router --json` |

Use the names of your connections. A provider name also works without a connection. One Meridian connection can serve Claude and ChatGPT, and the answer does not say which was read, so check each through a connection with its `profile`. The check worked if `evidence` is `quota_only` and `windows` is not empty. `status` stays `unavailable`, because the check does not test a model. The built-in ChatGPT login has no usage to check.

### Upgrade from 0.3.0

Version 1 settings replace the aliases and named routes of 0.3.0. The new version still serves an old file unchanged, but commands that edit settings ask you to migrate first.

```sh
rproxy settings migrate --dry-run
rproxy settings migrate
```

The preview shows every route before and after, and what clients set to `genius` or `ultra` will get. Nothing changes until you confirm, or add `--yes` in a script. Your old file is kept beside the new one as `settings.v0.TIME.json`. A running server restarts in the background with the environment of this shell, so set your provider keys there first. Active streams end. A server that uses the same file with another `PROXY_ADDR` is not restarted, so stop it before you migrate.

- **Genius now means the former Ultra,** and the former Genius is now Smart. If Ultra had no model, Genius keeps its model and Smart gets a copy. A client set to `ultra` gets Genius for now, so select `genius` instead.
- **Fallback now tries every target** of a route, not only a second one.
- **The migration stops with instructions** if you already have an alias or route called `smart`, a `pinned` route with several targets, or a named route with the model `auto` on a `chatgpt` connection. It also stops if a server runs and this shell lacks a provider key that the server needs.

**Refresh the plugins you use.** The published 0.3.0 OMP and OpenCode plugins read `aliases --json`. That feed cannot describe routes with profiles, saving lists or more than two targets. Run the matching commands below with the upgraded binary. Restart the clients so they read the full catalog. Run Connect again for static configurations and restart sessions that used `ultra` or `genius`.

```sh
rproxy install omp
rproxy install opencode
rproxy install codex
```

**If restart fails after the write**, version 1 settings are already saved. Fix the startup problem and run `rproxy start` to keep them. To revert instead, stop the server. Use the matching timestamp for both backups. The migration backs up the session store after the old server stops. The rollback copy keeps explicit bindings that 0.3.0 understands. If the upgraded server already recorded per-route sessions or unbound activity, migration also saves the full original as `session-routes.before.TIME.json`. Use the `v0` copy with the old binary. Save any changes made since the upgrade before restoring.

To return to 0.3.0, replace `TIME` below with the number from your settings backup. Check that the backup files are present before continuing. If there was no session store before migration, keep the newer one aside. The refreshed plugins can still read the old alias feed.

```sh
rproxy stop
cd "${XDG_CONFIG_HOME:-$HOME/.config}/rproxy"
cp -p settings.v0.TIME.json settings.json
if [ -f session-routes.v0.TIME.json ]; then
  cp -p session-routes.v0.TIME.json session-routes.json
elif [ -e session-routes.json ]; then
  mv -i session-routes.json session-routes.new.json
fi
```

Restore the published 0.3.0 binary at its previous path, then run `rproxy start`. The old binary rejects version 1 settings with an unknown `version` field error.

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

The verified OpenCode 2.5.1 host resolves the SDK import without a separate npm install. Both hosts keep static providers alongside the plugin. When linking directly, remove only the old `providers.rproxy` block from the relevant client configuration first, preserving other providers. `rproxy install` migrates recognized legacy generated blocks. OpenCode merges global, project and system configuration layers; if another layer contains an overlapping provider or plugin, the installer names that file so you can remove the entry and retry. Alternatively, keep a static configuration and do not install the plugin.

For upstream Pi, link the local package with `pi install "$PWD/plugins/pi"` and run `pi --list-models rproxy`. If Pi already loads rproxy from another package path or a static provider entry, the managed installer reports the overlap so you can select the active registration.

## Codex CLI profile

Codex needs a route without a `saving` list whose only target is a ChatGPT model, on Meridian or on the built-in login.

```sh
rproxy install codex --dry-run
rproxy install codex
codex --profile rproxy
```

The installer picks such a route, `genius` first, and writes a dedicated profile under `CODEX_HOME` or `~/.codex`. Run it again after changing the route or the gateway address. The route needs a single target because Codex sends encrypted reasoning that no other provider can read. The supported build for this profile is Codex CLI 0.178.0-alpha.5. It passed streaming, a shell-tool round trip, and encrypted reasoning replay through rproxy with an isolated ChatGPT fixture.

## Static OMP example

The [static provider example](examples/omp/models.yml) lists two routes for OMP without the plugin. Merge its `rproxy` entry under `providers` in `~/.omp/agent/models.yml`, then create the routes if you do not have them, with models available to you.

```sh
rproxy connection add meridian meridian
rproxy route set genius --target meridian/fable
rproxy route set chatgpt --target meridian/gpt-6.2-sol
omp --model rproxy/genius
# Or: omp --model rproxy/chatgpt
```

Update its `baseUrl` if the listener changes. Copy [icon-512.png](assets/brand/icon-512.png) next to `models.yml` as `rproxy.png` and add `providerIcons: { rproxy: rproxy.png }` to show the icon.

## Service and verification

On macOS and Linux, `rproxy start` launches a background process. Use `rproxy status`, `rproxy stop`, and `rproxy restart` from any terminal. Running `rproxy` without arguments serves in the foreground. An externally started Meridian remains running when rproxy stops.

Both forms of status are read-only. You can check a stopped instance without starting it or fetching usage. The terminal shows the rproxy mark on wide Unicode terminals. Set `NO_COLOR=1` for monochrome.

```sh
rproxy status
rproxy status --json
```

The [menu bar app](crates/rproxy-menu-bar/README.md) reads one version 1 JSON object with `schema_version`, `observed_at_ms` and `service.state`. Times use Unix milliseconds. Stopped is a successful observation. If the service cannot be identified safely, the command exits nonzero with a short diagnostic on stderr. A two-second control deadline leaves room for the app's three-second timeout.

- `recent_routes` holds up to 20 accepted requests, newest first. Each row gives the tier, final provider and model, and the reason recorded during dispatch. A row means the response began. It does not confirm stream completion. History resets on restart. Custom route names and unrecognized models are masked.
- `quota` reports cached windows, reset times and sample ages for up to 32 targets with eight windows each. A partial list is marked `truncated`. A target waiting for a safe usage reading can coexist with a running server. Missing details mean unavailable.
- The adapter understands starting, running, stopped, recovering and failed. Recovery and last failure require the supervisor from [#40](https://github.com/LennardZuendorf/proxy/issues/40). On an older server only readiness may be available.

**When GitHub Actions is unavailable.** `task verify -- --pr <n>` ([docs/verification.md](docs/verification.md)) runs the gate on the machine that invokes it and publishes `vm/lint`, `vm/tests`, `vm/gateway` and `vm/secret-scan` as commit statuses on a pull request's head SHA. A check that did not run (for example the client-gateway arm without its pinned harnesses) posts `pending`, never `success`.

`./tests/run.sh` runs the unit tests, the build and the integration suites, which use isolated processes and loopback fixtures. Run a single suite like this.

```sh
cargo build --locked
python3 tests/config_cli.py target/debug/rproxy
```

The host smoke tests use temporary homes and loopback fixtures. Route discovery and tool round trips were verified with OMP 19.6.1, OpenCode 2.5.1, and Pi 1.10.0. The Codex wire fixture and the last two tests use macOS sandboxing.

```sh
python3 tests/client_plugins.py target/debug/rproxy --installation native
python3 tests/client_plugins.py target/debug/rproxy --installation rproxy
python3 tests/plugin_gateway.py target/debug/rproxy
python3 tests/plugin_session_lifecycle.py target/debug/rproxy
python3 tests/pi_plugin.py target/debug/rproxy --pi "$(command -v pi)"
python3 tests/codex_profile.py target/debug/rproxy --codex "$(command -v codex)"
python3 tests/smoke_claude_code.py target/debug/rproxy
python3 tests/smoke_omp_opencode.py target/debug/rproxy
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
