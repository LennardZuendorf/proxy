# rproxy settings

The user manages aliases in a terminal menu backed by ~/.config/rproxy/settings.json (respect XDG_CONFIG_HOME). An alias names a primary provider/model and an optional fallback provider/model. Initial defaults preserve genius and chatgpt and the existing model environment overrides. Credentials stay in their existing stores.

The daemon serves inference separately from the settings command. A route is selected from a validated configuration snapshot per request. Try the fallback once on capacity or transient upstream errors before sending a response. Never replay a partial stream. Messages can serve Meridian targets. Responses can serve either provider using Meridian's Responses endpoint for Claude. Publish the compatible input protocol for each alias in generated client settings.

Connect previews owned configuration changes, requests confirmation, and applies them while preserving unrelated settings and credentials. OMP and OpenCode receive models in the protocol their routes support. Claude Code gets Messages-compatible aliases with gateway settings. The terminal clearly identifies omitted incompatible aliases. Route testing makes a small real inference call and identifies the serving model.
