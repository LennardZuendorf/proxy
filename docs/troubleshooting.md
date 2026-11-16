# Troubleshooting

Start with `proxy doctor`. It runs every check described below and prints a
pass/fail line for each. If doctor is clean and something still looks wrong,
check the Headroom log next.

> **Verification status.** The checks below are accurate to the current code
> (`packages/core/src/doctor/checks.ts`, `packages/hook-opencode/src/detect.ts`).
> A full manual run of this stack — real Headroom, real Meridian, real OpenCode,
> a live Claude Max session — has not been performed against this code yet.
> Treat behavior described here as "this is what the code does," not "this has
> been confirmed working end to end."

## Finding the log

Headroom's own stdout/stderr is redirected to a log file at start time (it is
not printed to your terminal, since `proxy up` detaches the process):

```
<state dir>/headroom.log
```

The state directory is `$XDG_STATE_HOME/proxy` if `XDG_STATE_HOME` is set in
your environment, otherwise `~/.local/state/proxy`
(`packages/core/src/state/paths.ts`). The same directory also holds
`headroom.pid`, the pidfile `proxy up`/`proxy down` use to track the running
process.

If `proxy up` reports that it could not spawn `headroom`, the message includes
the `headroom.log` path. A missing executable is reported directly and does
not write anything to that log. Install the context-compression package with
`pipx install 'headroom-ai[proxy]'`, `uv tool install 'headroom-ai[proxy]'`, or
`pip install 'headroom-ai[proxy]'`; it provides the
`headroom` command. The `[proxy]` extra is not optional for this tool: without
it `headroom proxy` starts, prints `Proxy dependencies not installed. Run: pip
install headroom-ai[proxy]` (`No module named 'fastapi'`) and exits, so
`proxy up` fails with "exited before answering /health". For Python startup
errors after the executable starts, read the tail of `headroom.log`. `proxy
doctor` also checks that `headroom` is present on `PATH` and that its health
endpoint responds.

## Reading a `proxy` failure

An expected failure — headroom not installed, `/health` never answering,
a malformed `profiles.json`, a stale pidfile — prints one actionable line to
stderr and exits `1`:

```
proxy: failed to spawn headroom: spawn headroom ENOENT (see ~/.local/state/proxy/headroom.log)
```

No stack trace accompanies it: the message already says what to do. If you need
the stack (to report a bug, or to see which call site raised), re-run with:

```
PROXY_DEBUG=1 proxy up
```

A failure that is *not* expected — a `TypeError` or anything else that is the
bug rather than a user mistake — always keeps its stack, with or without
`PROXY_DEBUG`. Code: `failureLines`/`main` in `packages/cli/src/index.ts`.

## What `proxy doctor` checks

Doctor runs five checks today: two harness-agnostic checks (Headroom's binary
and health) and three specific to the OpenCode hook (config routing, Meridian
profile activation, Meridian version). A future harness hook would bring its
own checks alongside these, not replace them.

### `headroom-health`

Sends `GET /health` to the local Headroom instance
(`http://127.0.0.1:8787/health` by default, or the `PROXY_HEADROOM_PORT` /
`HEADROOM_PORT` override — see the README's Ports section), reports the HTTP
status, and attributes the answer: a `200` is only `[ok]` when the socket
belonging to it is headroom's, or when no headroom is recorded and the process
that holds it is one.

- **Fails with "unreachable"**: Headroom isn't running, or is listening on a
  different port than `proxy` expects. Check `headroom.log` for a crash, and
  confirm nothing else is bound to the configured port.
- **Fails with a non-2xx status**: Headroom is up but unhealthy — check
  `headroom.log` for the specific error; this is Headroom's own health
  response, not something `proxy` can diagnose further.
- **Fails naming the port's occupant** — `port 8787 is served by pid 2472335
  (srv-hermes-webui), not headroom`: the port is answering, but the process
  holding the listening socket is not headroom, so that `200` says nothing
  about this stack. The message names the pid and, where the OS will say
  (Linux), the systemd unit that holds it. This is the `srv-hermes-webui`-on-8787
  case ([issue #16](https://github.com/LennardZuendorf/proxy/issues/16)): `up`
  used to accept that `200`, rewrite both config files at the other service, and
  exit 0 while headroom died of `EADDRINUSE`. Now both `up` and `doctor` fail,
  name the pid that holds the port, and point at `PROXY_HEADROOM_PORT`.
- **Fails with `headroom not running (no pidfile …)` or `(stale pidfile …)`**:
  no pidfile records a live headroom, so a `200` on the port cannot be attributed
  to one. A pidfile naming a pid that is gone is reported as stale (run
  `proxy down` to clear the record); a machine that never ran `proxy up` has no
  pidfile at all. Both used to be `[ok]` on any `200` — printing that
  contradiction (`[fail] headroom-binary` next to `[ok] headroom-health`) is what
  this check did. One case in this branch does pass, with a note: the port is
  held by a process that *is* headroom by name but which this stack did not
  start, so the message says so and tells you to stop it and run `proxy up`, or
  to move the stack.
- **Fails with `EADDRINUSE` in the log / `up` never reaches health on that host**:
  something else owns the port (on the home server it is `srv-hermes-webui` on 8787).
  Move the stack instead of the service: `PROXY_HEADROOM_PORT=9000 proxy up`.

### `opencode-config`

Checks that `opencode.json` in the current working directory routes
`provider.openai.options.baseURL` to `http://127.0.0.1:8787/v1` (or the
resolved port override) and includes `opencode-with-claude` in `plugin[]`.

- **Fails**: the file is missing or either owned setting is wrong. Run `proxy up` from your OpenCode
  project directory — `proxy up` is what writes this file's `openai`
  provider block and required plugin entry, and doctor confirms those values.

### `headroom-binary`

Checks whether an executable named `headroom` is available on `PATH` and
reports its resolved path. Install it with `pipx install 'headroom-ai[proxy]'`,
`uv tool install 'headroom-ai[proxy]'`, or `pip install 'headroom-ai[proxy]'`
if it is missing — the `[proxy]` extra is what `headroom proxy` needs.

### `meridian-profile`

Calls Meridian's own `/profiles/list` endpoint and confirms the
`via-headroom` profile (the one `proxy` writes into `profiles.json`) is not
just present but the *active* profile.

- **Fails with "unreachable"**: Meridian isn't running. Since `hook-opencode`
  deliberately does not manage Meridian's process (see
  `docs/architecture.md`, "Meridian process ownership is a hook decision"),
  this almost always means `opencode-with-claude` — the plugin that owns
  Meridian's lifecycle for OpenCode — isn't active. Confirm the plugin is
  installed and enabled in `opencode.json`.
- **Fails with "not found"**: `profiles.json` doesn't have a `via-headroom`
  entry at all, or Meridian isn't reading the file `proxy` wrote to. The
  doctor message points at `docs/architecture.md`'s "Meridian process
  ownership" section here on purpose: the most likely cause
  is a **second Meridian instance** — `opencode-with-claude`'s own Meridian
  manager fell back to a random port (because something else was already
  bound to `:3456`) and spawned an instance that never saw the profile
  `proxy` wrote. Note that today's check infers this from the profile being
  missing; it does not independently probe for a second listener on the
  port, so treat the split-brain read as the *likely* explanation, not a
  confirmed one — check `ps` / `lsof` for a second `meridian` process if you
  need to be sure.
- **Fails with "exists but is not active"**: the profile is there, but
  something else is selected in Meridian right now — the Claude leg is
  reaching Anthropic directly, bypassing Headroom, with no compression
  applied and no error to signal it. Re-run `proxy up`, or select
  `via-headroom` in Meridian yourself.

### `meridian-version`

Resolves the installed `@rynfar/meridian` package (walking up from a local
`require.resolve`, then falling back to `npm root -g` and the paths
`opencode-with-claude` installs it under) and compares its version against
`1.62.6`.

- **Fails with "could not resolve"**: `@rynfar/meridian` couldn't be found at
  all — `opencode-with-claude` is probably not installed.
- **Fails with a version below `1.62.6`**: see the next section — this is the
  check that exists specifically to catch an unpatched Meridian before it
  causes intermittent, hard-to-reproduce failures on the Claude leg. Run
  `npm install -g opencode-with-claude@latest` and re-check.

## The Meridian `session_turn_conflict` bug class

**Symptom**: intermittent tool-call failures and multi-second stalls, on the
Claude leg specifically (OpenAI/OpenRouter/compat legs don't go through
Meridian and are unaffected). A real turn can wait several seconds and then
come back as an HTTP 400 with body `session_turn_conflict`.

**Root cause**: OpenCode runs its own internal one-shot agents — `title`,
`summary`, `compaction` — under the *same session id* as the user's real
conversation. Meridian serializes turns behind a per-session lease. Before
the fix, both the internal agent's turn and the user's real turn shared one
lease and one lineage: whichever one wins the race commits its own
single-message lineage, and the other is then evaluated against that
lineage and rejected as `unrelated-history` — which is what surfaces as
`session_turn_conflict`. It's a race, so it's intermittent by nature: it
depends on whether a title/summary agent happens to fire around the same
time as your real turn.

**The fix**: landed upstream in `@rynfar/meridian`, scoping the session key
by the `x-opencode-agent-mode` header — a header only the
`opencode-with-claude` plugin sends, distinguishing OpenCode's internal
agents from the user's real conversation even though both carry the same
session id. `1.62.6` is the first version with the fix
(`packages/hook-opencode/src/detect.ts`, `MIN_SAFE_MERIDIAN_VERSION`).

**Why doctor pins the version rather than just documenting it**: this is one
instance of a recurring bug class in Meridian's passthrough tool-call
plumbing, not a one-off. It's also the kind of failure that's easy to
misdiagnose as flaky infrastructure, a slow model, or a OpenCode bug, because
nothing about the symptom (an occasional slow or failing turn) points at
Meridian specifically. The `meridian-version` check exists so `proxy doctor`
can rule this class of failure in or out with one deterministic check,
instead of you finding it by reading Meridian's changelog after the fact.
If you're hitting intermittent tool-call failures on the Claude leg and
haven't run `proxy doctor` yet, run it first — it's a much faster path to
an answer than reproducing the race by hand.

If doctor reports `meridian-version` failing, upgrading
`opencode-with-claude` (which pulls in the fixed `@rynfar/meridian`) and
restarting the OpenCode session resolves it. If doctor passes this check and
you're still seeing the symptom, it's worth filing upstream — the design
notes this as an actively maintained but recurring bug class in Meridian, not
one this project can patch around (`proxy` deliberately does not fork or
patch either tool it wraps).
