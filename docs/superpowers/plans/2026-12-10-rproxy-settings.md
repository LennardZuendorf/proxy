# Settings and routing implementation plan

**Spec:** `docs/superpowers/specs/2026-12-10-rproxy-settings-design.md`

1. Implement typed JSON settings, validation, defaults, atomic replacement and detection of stale edits. Read settings per inference request so alias edits apply without a restart.
2. Resolve alias to primary and optional fallback. Keep native Messages on Meridian and native Responses on ChatGPT. For mixed routes use Responses for both. Filter client exports by protocol. Attempt fallback once for 429 or transient 5xx before streaming. Return route identity to Test without exposing credentials.
3. Add start, stop, status and restart for a separate process. Verify ownership and readiness without killing arbitrary PIDs. Keep the existing foreground entry point and owned/external Meridian semantics.
4. Implement Connect preview/apply for OMP YAML, OpenCode v2 provider config, and Claude Code gateway settings. Preserve unrelated values, avoid printing secrets, detect changed files between preview and apply, and apply atomically.
5. Implement terminal menus for list/add/edit, choosing provider and model, setting/clearing fallback, testing, connecting clients and controlling the daemon. Allow explicit model IDs alongside catalog choices.
6. Verify with temporary homes, existing protocol fixtures, retryable and nonretryable routing failures, mixed-provider wire format, daemon ownership, three client previews/applies, actual terminal interaction and an installed smoke test. Keep the actual client setup opt-in.

## Preimplementation review

The routing, client and service reviewers identified three acceptance conditions:

- Use a private control socket and lifecycle lock, report ready after HTTP bind and initialization, and distinguish foreground and externally owned processes. Lock the stale-edit comparison and atomic config write together. Invalid JSON produces a visible error.
- The retry statuses are 429, 500, 502, 503, 504 and 529. Never replay a partial stream or transfer provider-specific continuation state across providers. Mixed aliases advertise Responses with self-contained history. ChatGPT and eligible fallback routes must remain usable during a Meridian outage.
- Generate protocol-specific OpenCode v2 provider entries. Preserve unrelated client configuration; redact credentials in previews and check the file again before applying. Export only Messages-compatible aliases to Claude Code. Verify with isolated configs before touching any live profile.
