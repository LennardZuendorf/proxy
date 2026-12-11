# OMP genius routing implementation plan

**Goal** — Run one Rust service between OMP and the user's local Meridian instance. See the [feature spec](../specs/2026-12-10-omp-meridian-design.md).
**Spec:** `docs/superpowers/specs/2026-12-10-omp-meridian-design.md`

1. [x] Add a standalone Cargo package and lockfile. In src/main.rs bind to 127.0.0.1:8788 by default. Allow an explicit Meridian loopback address (default 127.0.0.1:3456) and select a model from its catalog. Start with one Messages handler and HTTP client.
2. [x] Rewrite the top-level model only. Stream JSON or SSE responses and preserve errors, identity headers and cancellation. Supply optional local Meridian API key from the environment. Strip hop-by-hop headers and incoming credentials. Reject invalid requests and unknown aliases locally.
3. [x] Add a loopback integration fixture under tests/. Check the rewritten request, tool result IDs, stable primary and distinct side-session identifiers, cache controls, first SSE event before completion, errors and unreachable upstream.
4. [x] Document startup, isolated OMP provider config, model selection and live verification in the README.
5. [x] With live Meridian, send a scratch-file read through OMP, then a second main turn. Correlate Meridian continuation and replay diagnostics. Start an independent session as a control.
6. [x] Run cargo fmt --check, cargo test, cargo clippy and vibe-spec validate --strict. Record live and fixture outcomes separately.

7. [x] Probe the catalog, launch the installed Meridian CLI on connection refusal, and verify startup, attach, child exit, and owned-process cleanup.

OMP 19.4.9 completed a read tool loop and resumed a local conversation through the Rust binary against a loopback fixture. The upstream saw stable session metadata and headers on all three requests. A fresh OMP session sent distinct identifiers. The shipped provider example was used with only the listener port changed.

Verified automatic startup and shutdown against Meridian 1.98.0. The installed service advertised claude-opus-5-5 and the router selected it.

Live acceptance passed on 2026-12-10 at 12:58 Stockholm. OMP executed read (toolu_01GmxMsP…), and its tool result and final answer contained the random file marker. The next user turn recalled the marker with zero tool calls. Meridian request 861da4fe resumed checkpoint 9ddbfb99 and produced ee4982f0. Follow-up ab90ac02 resumed ee4982f0. Both recorded lineage=continuation and isResume=true. Independent control 81676cdd recorded lineage=new and isResume=false.
