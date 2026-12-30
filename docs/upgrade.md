# Upgrade Proxy

[Proxy](../README.md) · [Agents](agents.md) · [Providers](providers.md) · [Routing](routing.md)

## Homebrew

Finish active requests and stop Proxy before upgrading. Keep the same
provider environment when restarting. If your settings are in the 0.3.0
format, [preview the migration](#preview-and-migrate) and review the
[tier names](#tier-names) before launching agents.

```sh
rproxy stop
brew upgrade LennardZuendorf/tap/rproxy
rproxy --version
rproxy start
rproxy status
```

Expect `rproxy is running`. If a plugin still points at the old binary,
[reinstall it](agents.md) and restart your agent. Stop Proxy before
uninstalling it, too. Homebrew leaves settings and credentials in place.

## Upgrade to settings version 2

Existing settings keep working without any change. Use the Routing policies
wizard to create a version 2 policy, or upgrade the format by itself:

```sh
rproxy settings migrate --to 2 --dry-run
rproxy settings migrate --to 2
```

The version-only upgrade preserves routes and connections. Update any running
worker that does not read version 2 before applying. For a 0.3.0 file, finish
active requests and stop all servers using the file first. The same command
applies the [tier-name migration](#tier-names) and backs up the old session store.

The migration saves the previous file beside `settings.json` as
`settings.v1.<time>.json` or `settings.v0.<time>.json`. To roll back, stop
the server, preserve the current files, restore the backup, and start the
matching older binary. The backup retains your previous routing targets and
does not change any provider login.

## Tier names

Proxy reads settings in the 0.3.0 format, which Proxy 0.3.0 and earlier wrote,
and keeps serving them until you migrate. `rproxy settings validate` tells you if
your file is in that format.

**A client set to `genius` can start using a different model.** If you
want to keep the former Genius model after migration, select `smart`.

| Before | After |
| --- | --- |
| `ultra` | `genius` |
| `genius` | `smart` |
| `responsive` and `efficient` | Same names |
| No mapped `ultra` | The old Genius mapping goes to both `genius` and `smart` |

## Before you switch

1. Save **the path to the executable** with `command -v rproxy`.
   Record the old mappings with `rproxy aliases`. Plugins from 0.3.0 read
   `rproxy aliases --json`.
2. Close agents and finish active streams. Run `rproxy stop` for each
   `PROXY_ADDR` using this configuration. A migration can only restart
   the instance at the current address.
3. Keep private backups of the files below, including any client settings
   that registration will change. Preserve file permissions. Migration also
   backs up the settings file and any session store.

| Save if present | Default location |
| --- | --- |
| Settings and session bindings | `${XDG_CONFIG_HOME:-$HOME/.config}/rproxy/settings.json` and `session-routes.json` beside it |
| Managed plugin packages, as a directory | `${XDG_DATA_HOME:-$HOME/.local/share}/rproxy/plugins` |
| Client registrations | [Agent settings](agents.md#static-connect), plugin registrations and any generated Codex profile |

## Preview and migrate

Put the new binary first on `PATH`. Check for `settings migrate` in help,
then inspect the proposed changes.

```sh
command -v rproxy
rproxy --help
rproxy aliases --json
rproxy settings migrate --dry-run
```

An unversioned file keeps its old names until you confirm. Starting the
server alone leaves the file unchanged. If you have no existing
settings, [map a provider](providers.md) instead. The old `GENIUS_MODEL`
and `CHATGPT_MODEL` variables do not populate a fresh configuration.

- Check targets, protocols and dropped entries. A named route wins over
  an alias with the same ID. The displaced mapping remains in the backup.
- A primary and fallback become ordered targets with explicit `default`
  mode. Existing saving lists and Meridian `auto` are preserved. A longer
  route can try more than one fallback before output.
- Resolve a custom `smart`, a multi-target `pinned` route or `auto` on a
  built-in ChatGPT connection before retrying. Run the dry run again.

To save, run `rproxy settings migrate` in a terminal and confirm. Use
`--yes` only in a script after checking the dry run. The command keeps
`settings.v0.TIME.json` beside the new file and writes version 1 once.
A session store gets a 0.3.0-compatible `session-routes.v0.TIME.json`
backup. If newer records were omitted from it, the full original is in
`session-routes.before.TIME.json`. Keep the printed backup paths.

**If a server is running**, migration ends active streams and attempts
a background restart with the current shell’s environment. A missing
required key can block migration. Check the saved file and mappings
before launching any agents.

```sh
rproxy settings validate
rproxy route list
rproxy aliases --catalog
```

If you stopped the server, restore the provider environment and run
`rproxy start`. Check `rproxy status` for
`rproxy is running`.

## Refresh your agents

Refresh **each installed plugin** using the new binary before reopening
your agents. Old installations can point at the old executable. The
`aliases --json` feed that 0.3.0 plugins read can also omit routes with profiles, saving lists,
hosted targets or more than two targets.

- **OMP, OpenCode or Pi.** Follow the [plugin instructions](agents.md)
  for each agent you use. For example, preview `rproxy install omp --dry-run`
  and run `rproxy install omp </dev/null` to keep your mappings. Restart
  the client and compare its list with `rproxy aliases --catalog`.
- **Static clients.** Run [Connect](agents.md#static-connect) again and
  restart the client. Check the selected default in Claude Code.
- **Codex.** If you have an `rproxy` Codex profile, run `rproxy install codex --dry-run`
  and `rproxy install codex` again. Verify the selected route.

Start new conversations for `ultra` and `genius`. Proxy accepts
`ultra` as a hidden name for `genius`. Update saved
defaults and scripts now. Check `rproxy route show smart` and `rproxy quota`
before a new prompt. **Any model test may spend money.**

## Recover or roll back

**If saving failed**, check the message, `rproxy status` and the current
file before retrying. Correct the path, permissions or concurrent edit.
**If saving succeeded and startup failed**, the settings are already
version 1. Check `rproxy settings validate`, provider variables and the
listener address. Retry `rproxy start`, then `rproxy status`. Running
`rproxy` in the foreground can expose the startup error. The migration
error prints the restore command for rolling back while stopped.

To return to v0.3.0, close agents, stop Proxy and keep copies of
your newer settings and bindings. The old binary cannot use version 1
settings and may reject the new session store. The following example
preserves the current files in a new directory before restoring the old
settings. **Replace `TIME` with the number in your backup filename.**

```sh
(
  set -e
  rproxy stop
  cd "${XDG_CONFIG_HOME:-$HOME/.config}/rproxy"
  backup=settings.v0.TIME.json
  test -f "$backup"
  saved=$(mktemp -d ./before-rollback.XXXXXXXX)
  cp -p settings.json "$saved/"
  if [ -f session-routes.json ]; then
    mv session-routes.json "$saved/"
  fi
  cp -p "$backup" settings.json
  printf 'Newer files saved in %s/%s\n' "$PWD" "$saved"
)
```

1. If `session-routes.v0.TIME.json` exists, copy it to
   `session-routes.json`. Otherwise restore a compatible pre-upgrade copy
   if you have one or start fresh sessions.
2. Move the newer managed `plugins` directory aside before restoring its
   previous copy. The old installer can reject extra files in the newer
   package. Restore the old client registrations as well.
3. Put your original v0.3.0 executable first on `PATH`. If needed, use the
   [v0.3.0 archives](https://github.com/LennardZuendorf/proxy/releases/tag/v0.3.0)
   and verify the download against `SHA256SUMS`. Reinstall the old plugins
   if the executable path changed.
4. Check `command -v rproxy` and `rproxy aliases`, then run `rproxy start`.
   Restart the agents and verify their model lists. Changes made after
   the backup are absent from this restored setup.
