# Connect a model provider

[Proxy](../README.md) · [Agents](agents.md) · [Routing](routing.md) · [Upgrade](upgrade.md)

Choose which account should serve your requests. **Release** means Homebrew
v0.3.0. Follow release instructions on **earlier main at `cd90d19`**, where [plugins](agents.md#protocols-and-sessions)
also discover named routes. **Preview** means the [Solid base preview](versions.md#build-from-source)
with version 1 settings. Each recipe stands alone. Replace uppercase model
IDs with exact IDs your account supports. After mapping a model, run
`rproxy start` if stopped, then [connect an agent](agents.md).

| Account | Authentication | Allowance visible to Proxy |
| --- | --- | --- |
| [Claude via Meridian](#claude-via-meridian) | Claude sign-in | Preview only, by profile and model |
| [ChatGPT via Meridian](#chatgpt-via-meridian) | Meridian ChatGPT profile | Preview only, plan windows and credit policy when reported |
| [Built-in ChatGPT](#built-in-chatgpt-login) | macOS Keychain or `CHATGPT_ACCESS_TOKEN` | Unknown |
| [Ollama Cloud](#ollama-cloud-and-opencode-go) | `OLLAMA_API_KEY` | Manual check on release, cached windows in the preview |
| [OpenCode Go](#ollama-cloud-and-opencode-go) | `OPENCODE_API_KEY` | Manual check on release, cached windows in the preview |
| [OpenRouter](#openrouter) | `OPENROUTER_API_KEY` | Preview only, key limit or monthly budget |

Supply keys through your secret manager in the shell that starts Proxy.
Keep values out of commands, settings and version control. For Ollama Cloud,
Go and OpenRouter, use `key_env` to name a different variable, or pass
`--key-env MY_KEY_NAME` in the preview. A running server keeps its environment.
After changing keys, let streams finish and run `rproxy restart` from that shell.

## Claude via Meridian

Follow step 1 of the [quick start](../README.md#quick-start) to sign in and
start [Meridian](https://github.com/rynfar/meridian#quick-start). The default
addresses are `127.0.0.1:3456` for Meridian and `127.0.0.1:8788` for Proxy.
Set `MERIDIAN_API_KEY` for a protected gateway. Use `MERIDIAN_ADDR` and
`PROXY_ADDR` for custom numeric loopback addresses such as `127.0.0.1:8789`.

```sh
rproxy models
rproxy provider connect meridian
rproxy aliases
```

Choose `meridian`, accept suggestions or edit an individual name. Choose
**s** to go back, **f** to finish and **y** after reviewing the changes.
A saved ID stays fixed when the catalog changes. Discovery needs a running
Meridian. When serving mapped routes, Proxy can launch an installed Meridian
itself and stops the child it owns.

**Preview.** For a specific Claude profile, substitute its name for `work`
and use a model from `rproxy models`.

```sh
rproxy connection add office meridian --profile work
rproxy route set review --target office/CLAUDE_MODEL_ID
rproxy quota verify office --json
```

## ChatGPT via Meridian

**Preview only.** Use Meridian 1.83.0 or later with
[ChatGPT subscriptions](https://github.com/rynfar/meridian/blob/main/docs/configuration.md#chatgpt-subscriptions).
Add a profile once, or use one you already have. Check the profile’s
purchased-credit settings before sending a prompt.

```sh
meridian profile add personal --chatgpt
meridian profile list
```

Start Meridian with the account enabled. In a second terminal, configure a
single GPT target. This shape also works with the [Codex profile](agents.md#codex-cli).

```sh
rproxy models
rproxy connection add seat meridian --profile personal
rproxy route set coding --target seat/GPT_MODEL_ID
rproxy quota verify seat --json
rproxy route show coding
```

Replace `GPT_MODEL_ID` with a supported ID such as `gpt-6.2-sol`.
Proxy recognizes `gpt-`, `chatgpt-`, `codex` and `o` followed
by a digit as ChatGPT model prefixes on Meridian. Use Responses. The
release can mistake a Meridian-only GPT alias for a Messages model.

When multiple Meridian accounts could serve a model, set `--profile` on
each connection. Otherwise the preview’s `default` mode can proceed with unknown usage
and other modes can skip it with `profile_required` for a new identified
session. A profile identifies an account. Its billing settings still apply.

## Built-in ChatGPT login

**All builds.** On macOS, run `rproxy login chatgpt` and complete
sign-in. Proxy saves the login in Keychain. On Linux supply
`CHATGPT_ACCESS_TOKEN` to the server. This variable also overrides Keychain
on macOS. No Meridian process is required for this connection.

```sh
rproxy models
rproxy alias set chatgpt --primary chatgpt/GPT_MODEL_ID
rproxy aliases
```

Choose a candidate ID from the ChatGPT section. The list alone cannot
confirm access. Select `rproxy/chatgpt` in a Responses-capable agent.
The built-in login supplies no allowance data. The preview’s `saving` cannot
select it for a new identified session. There is no need to migrate your
login to try the other provider paths.

## Ollama Cloud and OpenCode Go

Get an API key from the provider and set the matching variable in the table
above. Use a model ID from that provider’s catalog. `rproxy models` only
lists Meridian models and built-in ChatGPT candidates.

**Release and earlier main.** The server does not refresh live allowance for routing. Use
`rproxy quota verify ollama-cloud --json` or `rproxy quota verify opencode-go --json`
for a manual check.
Live requests require paid consent. The following example
**authorizes charges** on both the connection and the route. Merge the
entries into `${XDG_CONFIG_HOME:-$HOME/.config}/rproxy/settings.json`,
preserving existing aliases and routes. Use `opencode-go` in place of
`ollama-cloud` and the matching model ID for Go.

```json
{
  "connections": {
    "cloud": { "provider": "ollama-cloud", "allow_paid": true }
  },
  "routes": {
    "cloud-code": {
      "preferred": [{ "connection": "cloud", "model": "OLLAMA_MODEL_ID" }],
      "allow_paid": true
    }
  }
}
```

Use [static Connect](agents.md#static-connect) for release named routes in
OMP or OpenCode. OpenCode Go needs a coding session ID on every request.
Static registration alone cannot guarantee the agent sends one. Prefer
the earlier main or preview plugins for Go.

**Preview.** Use `--included-only-confirmed` **only after verifying that
your account cannot bill beyond its allowance**. The flag records your
confirmation. It does not change the provider’s billing settings. Choose
the pair of commands for your provider.

```sh
rproxy connection add cloud ollama-cloud --included-only-confirmed
rproxy route set cloud-code --target cloud/OLLAMA_MODEL_ID
```

```sh
rproxy connection add go opencode-go --included-only-confirmed
rproxy route set go-code --target go/GO_MODEL_ID
```

This path needs fresh allowance. If the account can charge, omit the
confirmation flag and decide whether to [allow paid use](#spending-controls).
Check `rproxy quota verify cloud --json` or `rproxy quota verify go --json`.

In the preview, use self-contained text and function tools with Responses.
Send each function call with its result. Ollama Messages rejects forced
tool choice, documents and remote images. Go checks the selected model’s
advertised text and tool capabilities.

## OpenRouter

**Preview only. Treat every request as billable.** Set `OPENROUTER_API_KEY`
and a provider-side key limit. Replace `VENDOR/MODEL` with an exact ID.
The first slash separates the connection from the model. The commands
below **authorize paid use** after two confirmations.

```sh
rproxy connection add router openrouter --monthly-budget-usd 20 --allow-paid
rproxy route set paid-code --target router/VENDOR/MODEL --allow-paid
rproxy quota verify router --json
```

Check the model’s endpoint, tool, image and reasoning support. A model
that only accepts Responses can fail on a Messages route. Stored response
references cannot be replayed through this adapter.

The USD 20 example compares the key’s reported spending this UTC calendar
month against a local budget. Dispatch pauses if that budget is spent,
missing from a required reading or stale. Delayed readings and concurrent
calls can overshoot. Use provider-side limits for enforcement. With neither
a budget nor a key limit, remaining usage is unknown.

## Spending controls

On **Homebrew v0.3.0 and earlier main**, check your Claude or ChatGPT account
for usage, credit and overage settings. Proxy cannot see the remaining
allowance on these accounts. A primary and its fallback may use different
accounts. Check both before sending a prompt.

For [Ollama Cloud and OpenCode Go](#ollama-cloud-and-opencode-go), setting
`allow_paid` to `true` on both the connection and the route permits charges.
A manual quota check does not set a spending limit.

### Preview spending controls

- **The preview checks two permissions when it detects paid use.** Both the
  connection and the route need `--allow-paid`. For an existing cloud
  route, `rproxy connection set cloud --allow-paid` and
  `rproxy route set cloud-code --allow-paid` **enable charges** after
  confirmation. In scripts, pass `--confirm-paid` on each command to
  confirm both decisions. Use `--no-allow-paid` on either to revoke that permission.
- **ChatGPT via Meridian.** Without both permissions, use a selected seat
  with fresh included allowance for the applicable windows or a fresh
  policy that rules out credits. Startup, stale or partial readings, and
  an unselected seat among multiple seats can require both permissions.
  A depleted plan can use credits only if Meridian permits it and Proxy
  has both permissions.
- **Claude via Meridian and built-in ChatGPT.** Requests can proceed when
  usage is unknown and Proxy has no evidence of a possible charge. Check
  overage settings with the provider before routing to either account.
- **Saving mode can spend.** OpenRouter with sufficient budget can qualify.
  A bound session can continue on credits with consent. A request without
  session identity uses the main target order. For paid fallback only,
  put the paid target last on a `default` route.

## Verify allowance and model access

1. **Check a credential.** `rproxy quota verify NAME --json` reads usage
   with the current shell’s credentials, even without the server. Use a
   connection name. Release and earlier main support Ollama Cloud and Go. Preview adds
   Meridian and OpenRouter. For Meridian, check each profile separately.
2. **Read the evidence.** Look for `"evidence": "quota_only"` and nonempty
   `windows`. `status` can still say `unavailable` because the check sends
   no model request. Live inference via `--inference` is blocked.
3. **Inspect the running preview server.** Run `rproxy quota` for remaining
   usage, window, reset and age where available. Readings older than 120
   seconds are stale. `rproxy route explain coding --protocol responses`
   previews a choice and explains each candidate using cached readings
   without sending a prompt. Both commands accept `--json`.
4. **Test a model only if you accept the cost.** `rproxy settings test genius`
   sends a short prompt through the running server and **may cost money**.
   Substitute your route name. Release and earlier main accept aliases only. Preview sends
   this test without routing identity, so an identified agent can choose
   differently. Check the returned provider, model and text.

[Recorded agent checks](agents.md#verification-coverage) include one live
Claude path. Live matching of quota to the serving account remains
unverified here for Claude, ChatGPT, Ollama Cloud, OpenCode Go and OpenRouter.
