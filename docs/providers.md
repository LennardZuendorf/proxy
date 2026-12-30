# Connect a model provider

[Proxy](../README.md) · [Agents](agents.md) · [Routing](routing.md) · [Upgrade](upgrade.md)

Use Meridian for ChatGPT and Claude subscriptions. For other providers, choose a
direct Rust adapter or use OpenRouter for models in its catalog.
Replace uppercase model IDs with exact IDs your account supports. After
mapping a model, [connect an agent](agents.md). It starts the server when it needs it.

| Account | Authentication | Allowance visible to Proxy |
| --- | --- | --- |
| [ChatGPT via Meridian](#chatgpt-via-meridian) | `rproxy login meridian --chatgpt` | Plan windows and credit policy when reported |
| [Claude via Meridian](#claude-via-meridian) | `rproxy login meridian` | By profile and model |
| [Ollama Cloud](#ollama-cloud-and-opencode-go) | `OLLAMA_API_KEY` | Usage windows |
| [OpenCode Go](#ollama-cloud-and-opencode-go) | `OPENCODE_API_KEY` | Usage windows |
| [OpenRouter](#openrouter) | `OPENROUTER_API_KEY` | Key limit or monthly budget |

Supply keys through your secret manager in the shell that starts Proxy.
Keep values out of commands, settings and version control. For Ollama Cloud,
Go and OpenRouter, use `key_env` to name a different variable, or pass
`--key-env MY_KEY_NAME`. A running server keeps its environment.
After changing keys, let streams finish and run `rproxy restart` from that shell.

## Claude via Meridian

Run `rproxy login meridian` to set up Meridian and sign in to Claude. Proxy
starts Meridian when it needs it. The default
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
A saved ID stays fixed when the catalog changes. Proxy launches an installed
Meridian for discovery and for mapped routes, and stops the child it owns.

For a specific Claude profile, substitute its name for `work`
and use a model from `rproxy models`.

```sh
rproxy connection add office meridian --profile work
rproxy route set review --target office/CLAUDE_MODEL_ID
rproxy quota verify office --json
```

## ChatGPT via Meridian

Use Meridian 1.83.0 or later with
[ChatGPT subscriptions](https://github.com/rynfar/meridian/blob/main/docs/configuration.md#chatgpt-subscriptions).
Add a profile once, or use one you already have. Check the profile’s
purchased-credit settings before sending a prompt.

```sh
rproxy login meridian --chatgpt personal
rproxy meridian profile list
```

Omit the profile name to use `rproxy-chatgpt`. Meridian prints a device
code in the terminal. Complete sign-in in any browser, including on
another device. The CLI keeps running while you sign in and returns once
Meridian saves the seat.

Proxy sets up Meridian the first time you run `rproxy meridian` and starts it
when it needs it. If your Meridian needs options of its own to enable the
account, start `rproxy meridian` yourself first with those options. Then configure a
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
by a digit as ChatGPT model prefixes on Meridian. These models use Responses.

When multiple Meridian accounts could serve a model, set `--profile` on
each connection. Otherwise `default` mode can proceed with unknown usage
and other modes can skip it with `profile_required` for a new identified
session. A profile identifies an account. Its billing settings still apply.

### Switch an existing Intelligent setup to Meridian

Sign in to a ChatGPT seat in Meridian and set the seat's purchased-credit
policy to Never for verification. Run `rproxy policy setup` and choose
**Move ChatGPT to Meridian**. Add the named Meridian connection in the
wizard first if needed. The preview lists every built-in ChatGPT target,
including targets in saving lists. When you approve verification, the
wizard reads the pinned seat's quota and sends a short request to each
mapped model. Review the proposed routing changes before saving. If
verification fails or a running session still holds its old route, the
existing targets stay in place.

Choose **Routing policies** in `rproxy settings` to reopen the same
wizard. Configure provider reserves, connection overrides, the profile
preset and per-route exceptions under **Advanced**. Use
`rproxy policy setup --dry-run` for a draft without saving or testing a
provider. Use `rproxy route explain ROUTE` to see the next-session
prediction and its policy sources.

## Built-in ChatGPT login

Existing direct ChatGPT connections can keep using this login. Use
[Meridian](#chatgpt-via-meridian) for new ChatGPT connections or
[move your existing routes](#switch-an-existing-intelligent-setup-to-meridian)
with the policy wizard.

On macOS, run `rproxy login chatgpt` and complete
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
The built-in login supplies no allowance data, so `saving` mode cannot
select it for a new identified session.

## Other providers

rproxy uses Rig, a Rust library, to encode inference requests for the direct
Ollama Cloud, OpenCode Go, and OpenRouter adapters. Use OpenRouter when its
catalog includes the model you want. Adding another direct provider requires
an rproxy adapter for its credentials, inference protocol, and usage and
billing behavior.

## Ollama Cloud and OpenCode Go

Get an API key from the provider and set the matching variable in the table
above. Use a model ID from that provider’s catalog. `rproxy models` only
lists Meridian models and built-in ChatGPT candidates.

OpenCode Go needs a coding session ID on every request. Use the
[OMP, OpenCode or Pi plugins](agents.md). Static registration alone cannot
guarantee the agent sends one.

Use `--included-only-confirmed` **only after verifying that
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

Use self-contained text and function tools with Responses.
Send each function call with its result. Ollama Messages rejects forced
tool choice, documents and remote images. Go checks the selected model’s
advertised text and tool capabilities.

## OpenRouter

**Treat every request as billable.** Set `OPENROUTER_API_KEY`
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

Check your Claude or ChatGPT account for usage, credit and overage settings.
Proxy cannot always see the remaining allowance. A route’s targets may use
different accounts. Check each before sending a prompt. A manual quota check
does not set a spending limit.

- **Proxy checks two permissions when it detects paid use.** Both the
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
   connection name. It reads Ollama Cloud, OpenCode Go, OpenRouter and
   Meridian; the built-in ChatGPT login reports no usage. For Meridian, check
   each profile separately.
2. **Read the evidence.** Look for `"evidence": "quota_only"` and nonempty
   `windows`. `status` can still say `unavailable` because the check sends
   no model request. Live inference via `--inference` is blocked.
3. **Inspect the running server.** Run `rproxy quota` for remaining
   usage, window, reset and age where available. Readings older than 120
   seconds are stale. `rproxy route explain coding --protocol responses`
   previews a choice and explains each candidate using cached readings
   without sending a prompt. Both commands accept `--json`.
4. **Test a model only if you accept the cost.** `rproxy settings test genius`
   sends a short prompt through the running server and **may cost money**.
   Substitute your route name. It sends
   this test without routing identity, so an identified agent can choose
   differently. Check the returned provider, model and text.

[Recorded agent checks](agents.md#verification-coverage) include one live
Claude path. Live matching of quota to the serving account remains
unverified here for Claude, ChatGPT, Ollama Cloud, OpenCode Go and OpenRouter.
