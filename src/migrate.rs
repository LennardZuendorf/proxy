//! `rproxy settings migrate`: turns a 0.3.0 file into a version 1 file and
//! renames the tiers. Nothing is written before the user has seen the result.
use crate::{
    config_cli::shown_target,
    menu::prompt,
    service,
    settings::{
        self, ConnectionProvider, RouteConfig, RouteMode, RouteTarget, Settings, Snapshot, Target,
    },
    settings_shape::{self, shown, shown_id},
    settings_v0,
};
use std::{
    collections::BTreeSet,
    error::Error,
    fmt,
    fs::{self, OpenOptions},
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
};

pub const USAGE: &str = "Usage: rproxy settings migrate [--to 2] [--dry-run] [--yes]";

#[derive(Debug)]
pub struct Plan {
    pub settings: Settings,
    pub changes: Vec<Change>,
}

/// Why the file cannot be migrated as it is, and what the user has to edit.
#[derive(Debug)]
pub struct Conflict(String);

impl fmt::Display for Conflict {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(&self.0)
    }
}

/// One line or block of the preview.
#[derive(Debug)]
pub enum Change {
    Route {
        name: String,
        from: Option<&'static str>,
        served: Compared,
    },
    Dropped {
        alias: String,
        reason: String,
    },
    Connection {
        name: String,
        provider: String,
    },
    /// What a client that already selects this name will get.
    Client {
        name: &'static str,
        served: Compared,
    },
    Sessions(Vec<&'static str>),
}

/// What a name serves before and after. `None` is an unmapped name.
#[derive(Debug)]
pub struct Compared {
    before: Option<String>,
    after: Option<String>,
    same: bool,
    api_changes: bool,
}

impl Compared {
    /// `old` must still have its 0.3.0 rules.
    fn new(old: &Settings, new: &Settings, name: &str) -> Self {
        let route = |settings: &Settings| {
            let (_, route) = settings.resolve(name)?;
            (!route.targets.is_empty()).then(|| route.clone())
        };
        let (before, after) = (route(old), route(new));
        let api_changes = before.is_some()
            && after.is_some()
            && old.speaks_messages(name) != new.speaks_messages(name);
        Self {
            same: before == after && !api_changes,
            api_changes,
            before: before.map(|route| describe(old, name, &route)),
            after: after.map(|route| describe(new, name, &route)),
        }
    }
}

fn shown_alias_target(target: &Target) -> String {
    format!("{}/{}", target.provider, shown_id(&target.model))
}

/// Everything that decides which model answers and whether it may cost money.
fn describe(settings: &Settings, name: &str, route: &RouteConfig) -> String {
    let list = |targets: &[RouteTarget]| {
        let names: Vec<_> = targets
            .iter()
            .map(|target| {
                // An alias named a provider. Its connection is new to the user.
                let short = settings
                    .is_v0_alias(name)
                    .then(|| settings.shorthand(target));
                let mut text = match short.flatten() {
                    Some(short) => shown_alias_target(&short),
                    None => shown_target(target),
                };
                if let Some(effort) = &target.effort {
                    text += &format!(" (effort {})", shown_id(effort));
                }
                text
            })
            .collect();
        names.join(", ")
    };
    let mut text = list(&route.targets);
    if let Some(saving) = &route.saving {
        text += &format!("; saving: {}", list(saving));
    }
    let mode = route.mode.unwrap_or(settings.mode);
    if mode != RouteMode::Default {
        text += &format!("; mode {}", format!("{mode:?}").to_lowercase());
    }
    let paid = |target: &RouteTarget| {
        let connection = settings.connections.get(&target.connection);
        connection.is_some_and(|c| c.allow_paid)
    };
    if route.allow_paid && route.all_targets().any(paid) {
        text += "; may spend money";
    }
    let api = if settings.speaks_messages(name) {
        "Messages"
    } else {
        "Responses"
    };
    format!("{text} [{api} API]")
}

impl fmt::Display for Change {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        const UNMAPPED: &str = "not mapped";
        let text = |served: &Option<String>| served.clone().unwrap_or_else(|| UNMAPPED.into());
        match self {
            Self::Route { name, from, served } => {
                write!(out, "{}", shown(name))?;
                if let Some(from) = from {
                    write!(out, " (from {from})")?;
                }
                match &served.after {
                    None if served.same => return write!(out, ": {UNMAPPED}"),
                    Some(after) if served.same => return write!(out, ": unchanged, {after}"),
                    _ => {}
                }
                if served.api_changes {
                    write!(out, ": the API changes")?;
                }
                write!(
                    out,
                    "\n  before: {}\n  after:  {}",
                    text(&served.before),
                    text(&served.after)
                )
            }
            Self::Dropped { alias, reason } => {
                write!(out, "Dropped: alias {}{reason}", shown(alias))
            }
            Self::Connection { name, provider } if name == provider => {
                write!(out, "New connection {name}: aliases used plain {provider}.")
            }
            Self::Connection { name, provider } => write!(
                out,
                "New connection {name}: aliases used plain {provider}, and the name {provider} is taken by a connection with its own options."
            ),
            Self::Client { name, served } => {
                write!(out, "A client set to {name} ")?;
                if served.same {
                    write!(out, "keeps {}", text(&served.after))?;
                } else {
                    write!(
                        out,
                        "got {} and will get {}",
                        text(&served.before),
                        text(&served.after)
                    )?;
                }
                if *name == "ultra" {
                    write!(
                        out,
                        ", for now through a hidden name for genius. Select genius instead"
                    )?;
                }
                write!(out, ".")
            }
            Self::Sessions(names) => write!(
                out,
                "Restart client sessions that run on {}.",
                names.join(" or ")
            ),
        }
    }
}

pub fn plan(old: &settings_v0::Settings) -> Result<Plan, Conflict> {
    let engine = settings_v0::to_engine(old);
    check(old, &engine)?;

    let mapped = |name: &str| {
        let route = engine.routes.get(name)?;
        (!route.targets.is_empty()).then_some(route)
    };
    let (ultra, genius) = (mapped("ultra"), mapped("genius"));
    let mut settings = engine.clone();
    settings.v0_aliases = None;
    settings
        .routes
        .retain(|name, route| name != "ultra" && !route.targets.is_empty());
    // An explicit mode, as `to_engine` gives an alias, so that a later change of
    // the global mode does not affect the tiers.
    let tier = |route: Option<&RouteConfig>| {
        route.cloned().unwrap_or(RouteConfig {
            mode: Some(RouteMode::Default),
            ..Default::default()
        })
    };
    // Without `ultra`, clients set to genius keep their model.
    let mut rename = |to: &str, route| settings.routes.insert(to.into(), tier(route));
    rename("genius", ultra.or(genius));
    rename("smart", genius);
    for name in ["responsive", "efficient"] {
        rename(name, mapped(name));
    }
    settings
        .validate()
        .map_err(|error| Conflict(format!("The migrated settings would be invalid: {error}")))?;

    let mut changes: Vec<_> = settings
        .routes
        .keys()
        .map(|name| Change::Route {
            name: name.clone(),
            from: match name.as_str() {
                "genius" if ultra.is_some() => Some("ultra"),
                "smart" if genius.is_some() => Some("genius"),
                _ => None,
            },
            served: Compared::new(&engine, &settings, name),
        })
        .collect();
    for (name, alias) in &old.aliases {
        let tier = settings_v0::DEFAULT_ALIASES.iter().any(|(t, _)| t == name);
        let reason = match &alias.primary {
            Some(primary) if old.routes.contains_key(name) => {
                let fallback = alias
                    .fallback
                    .iter()
                    .map(|t| format!(", {}", shown_alias_target(t)));
                format!(
                    " ({}{}), because the route of the same name hides it.",
                    shown_alias_target(primary),
                    fallback.collect::<String>()
                )
            }
            None if !tier && !old.routes.contains_key(name) => ", because it has no target.".into(),
            _ => continue,
        };
        changes.push(Change::Dropped {
            alias: name.clone(),
            reason,
        });
    }
    for (name, connection) in &settings.connections {
        if !old.connections.contains_key(name) {
            let provider = match connection.provider {
                ConnectionProvider::Chatgpt => settings::Provider::Chatgpt,
                _ => settings::Provider::Meridian,
            };
            changes.push(Change::Connection {
                name: name.clone(),
                provider: provider.to_string(),
            });
        }
    }
    for name in ["genius", "ultra"] {
        let served = Compared::new(&engine, &settings, name);
        if served.before.is_some() || served.after.is_some() {
            changes.push(Change::Client { name, served });
        }
    }
    if ultra.is_some() {
        let mut names = vec!["ultra"];
        names.extend(genius.map(|_| "genius"));
        changes.push(Change::Sessions(names));
    }
    Ok(Plan { settings, changes })
}

/// Stop where only the user can decide. Paths are those of the 0.3.0 file.
fn check(old: &settings_v0::Settings, engine: &Settings) -> Result<(), Conflict> {
    let paths: Vec<_> = [
        ("aliases.smart", old.aliases.contains_key("smart")),
        ("routes.smart", old.routes.contains_key("smart")),
    ]
    .into_iter()
    .filter_map(|(path, exists)| exists.then_some(path))
    .collect();
    if !paths.is_empty() {
        return Err(Conflict(format!(
            "The name smart is already in use, and the migration renames genius to smart. Rename {} to another name",
            paths.join(" and ")
        )));
    }
    for (name, route) in &old.routes {
        let engine_route = &engine.routes[name];
        let name = shown(name);
        let count = route.preferred.len();
        if count > 1 && route.mode.unwrap_or(old.mode) == RouteMode::Pinned {
            let because = if route.mode.is_some() {
                "is pinned"
            } else {
                "follows the global mode, which is pinned,"
            };
            return Err(Conflict(format!(
                "routes.{name} {because} but has {count} targets, and pinned allows only one. Keep one target in routes.{name}.preferred, or set routes.{name}.mode to default, intelligent or saving"
            )));
        }
        for (list, targets) in [
            ("preferred", engine_route.targets.as_slice()),
            ("saving", engine_route.saving.as_deref().unwrap_or_default()),
        ] {
            let auto = targets.iter().position(|target| {
                target.model == "auto"
                    && engine.connections[&target.connection].provider
                        == ConnectionProvider::Chatgpt
            });
            if let Some(i) = auto {
                return Err(Conflict(format!(
                    "routes.{name} uses the model auto on a chatgpt connection, but auto works only on meridian. Enter a model ID in routes.{name}.{list}[{i}].model"
                )));
            }
        }
    }
    Ok(())
}

/// The variables that hold the keys of the connections routes use.
fn needed_keys(settings: &Settings) -> BTreeSet<&str> {
    settings
        .routes
        .values()
        .flat_map(RouteConfig::all_targets)
        .filter_map(|target| settings.connections.get(&target.connection)?.key_env())
        .collect()
}

/// Copy the file as it was read, with its permissions, to a name that is free.
fn back_up(snapshot: &Snapshot, version: u8, seconds: u64) -> io::Result<PathBuf> {
    let path = snapshot
        .path()
        .with_file_name(format!("settings.v{version}.{seconds}.json"));
    write_backup(
        &path,
        snapshot.bytes().unwrap_or_default(),
        snapshot.path().metadata()?.permissions(),
    )?;
    Ok(path)
}

fn write_backup(path: &Path, bytes: &[u8], permissions: fs::Permissions) -> io::Result<()> {
    let explain = |e: io::Error| io::Error::new(e.kind(), format!("{}: {e}", path.display()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path).map_err(explain)?;
    let written = (|| {
        file.set_permissions(permissions)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        #[cfg(unix)]
        fs::File::open(path.parent().unwrap_or(Path::new(".")))?.sync_all()?;
        Ok(())
    })();
    if let Err(error) = written {
        // It is this call's own file, and half a backup is worse than none.
        let _ = fs::remove_file(path);
        return Err(explain(error));
    }
    Ok(())
}

// The last active session may still change until the old server has stopped.
fn back_up_sessions(path: &Path, seconds: u64) -> io::Result<Option<PathBuf>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => metadata,
        Ok(_) => {
            return Err(io::Error::other(
                "Expected a regular session-routes.json file",
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let backup = path.with_file_name(format!("session-routes.v0.{seconds}.json"));
    let bytes = fs::read(path)?;
    let compatible = crate::session_routes::v0_backup(&bytes)?;
    if compatible.is_some() {
        let full = path.with_file_name(format!("session-routes.before.{seconds}.json"));
        write_backup(&full, &bytes, metadata.permissions())?;
    }
    write_backup(
        &backup,
        compatible.as_deref().unwrap_or(&bytes),
        metadata.permissions(),
    )?;
    Ok(Some(backup))
}

fn show(path: &Path, plan: &Plan) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(
        out,
        "Migration of {} to version {}\n",
        path.display(),
        plan.settings.version
    )?;
    for change in &plan.changes {
        writeln!(out, "{change}")?;
    }
    writeln!(
        out,
        "
The published 0.3.0 plugins read aliases --json and can miss routes with profiles, saving lists or more than two targets.
Refresh installed plugins with rproxy install omp and rproxy install opencode, then restart those clients.
Afterwards, run Connect in rproxy settings and rproxy install codex again to update your clients.
The old file is kept beside the new one as settings.v0.<time>.json.
Existing sessions are backed up for rollback as session-routes.v0.<time>.json.
If the store includes newer session records, its exact copy is session-routes.before.<time>.json."
    )?;
    if plan.settings.version == 2 {
        writeln!(
            out,
            "For this upgrade, finish active requests and stop all servers using this file before applying."
        )?;
    } else {
        writeln!(
            out,
            "A running server restarts. Active streams end, and it then runs in the background with this shell's environment.\nA server that uses this file with another PROXY_ADDR is not restarted. Stop it first."
        )?;
    }
    out.flush()
}

/// One full stop at the end, whether or not the error has one.
fn sentence(error: impl fmt::Display) -> String {
    format!("{}.", error.to_string().trim_end_matches('.'))
}

fn quoted(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', r"'\''"))
}

fn confirm(dry_run: bool, yes: bool) -> Result<bool, Box<dyn Error>> {
    if dry_run {
        println!("\nDry run: nothing was changed.");
        return Ok(false);
    }
    if yes {
        return Ok(true);
    }
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err("Nothing was changed. Without a terminal, confirm with --yes.".into());
    }
    let answer = prompt("\nMigrate now? [y/N]")?.to_lowercase();
    let confirmed = matches!(answer.as_str(), "y" | "yes");
    if !confirmed {
        println!("Cancelled.");
    }
    Ok(confirmed)
}

/// Save a fully previewed wizard draft or a version-only upgrade. A first v2
/// write must not race an older worker and must leave a rollback file.
pub(crate) async fn save_v2(snapshot: &Snapshot) -> Result<Option<PathBuf>, Box<dyn Error>> {
    save_v2_draft(snapshot, false)
}

/// A verified provider cutover needs a rollback file even when the settings
/// already use v2.
pub(crate) async fn save_v2_cutover(
    snapshot: &Snapshot,
) -> Result<Option<PathBuf>, Box<dyn Error>> {
    save_v2_draft(snapshot, true)
}

fn save_v2_draft(snapshot: &Snapshot, cutover: bool) -> Result<Option<PathBuf>, Box<dyn Error>> {
    if snapshot.settings.version != 2 {
        return Err("Expected a version 2 settings draft.".into());
    }
    snapshot.check_writable()?;
    snapshot.settings.validate()?;
    let previous = snapshot.bytes().map(settings_shape::value).transpose()?;
    let already_v2 = previous.as_ref().is_some_and(|file| file["version"] == 2);
    // A missing file still needs the capability check before the initial v2 write.
    let _guard = if already_v2 {
        None
    } else {
        Some(service::settings_v2_guard(false)?)
    };
    if previous.is_none() || (already_v2 && !cutover) {
        snapshot.save()?;
        return Ok(None);
    }
    if !snapshot.unchanged()? {
        return Err(
            "Settings changed after the preview. Nothing was saved. Open a new preview.".into(),
        );
    }
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let backup = back_up(snapshot, if already_v2 { 2 } else { 1 }, seconds)?;
    snapshot.save()?;
    Ok(Some(backup))
}

pub async fn command(args: &[String]) -> Result<(), Box<dyn Error>> {
    let (mut dry_run, mut yes, mut v2) = (false, false, false);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--dry-run" if !dry_run => dry_run = true,
            "--yes" if !yes => yes = true,
            "--to" if !v2 && args.next().is_some_and(|version| version == "2") => v2 = true,
            _ => return Err(USAGE.into()),
        }
    }
    let mut snapshot = Snapshot::read(settings::path()?)?;
    let path = snapshot.path().to_owned();
    // Taking it makes the snapshot writable, with the previewed bytes as the
    // only file that `save` replaces.
    let Some(old) = snapshot.legacy.take() else {
        if v2 && snapshot.bytes().is_some() && snapshot.settings.version == 1 {
            println!(
                "Migration of {} to version 2. Existing routes and settings are preserved.",
                path.display()
            );
            println!(
                "Finish active requests and stop any worker that cannot read version 2 before applying."
            );
            if confirm(dry_run, yes)? {
                snapshot.settings.version = 2;
                if let Some(backup) = save_v2(&snapshot).await? {
                    println!(
                        "Migrated {}. The old file is at {}.",
                        path.display(),
                        backup.display()
                    );
                }
            }
        } else if snapshot.bytes().is_some() {
            println!(
                "Nothing to migrate: {} is already in the version {} format.",
                path.display(),
                snapshot.settings.version
            );
        } else {
            println!("Nothing to migrate: {} does not exist.", path.display());
        }
        return Ok(());
    };
    let mut plan = plan(&old).map_err(|conflict| {
        format!(
            "{conflict}. Edit {}, then run rproxy settings migrate again. Nothing was changed.",
            path.display()
        )
    })?;
    if v2 {
        plan.settings.version = 2;
    }
    show(&path, &plan)?;
    if !confirm(dry_run, yes)? {
        return Ok(());
    }

    let _guard = if v2 {
        Some(service::settings_v2_guard(true)?)
    } else {
        None
    };
    let running = !v2 && service::running()?;
    if running {
        let missing: Vec<_> = needed_keys(&plan.settings)
            .into_iter()
            .filter(|name| std::env::var(name).map_or(true, |key| key.is_empty()))
            .collect();
        if !missing.is_empty() {
            return Err(format!(
                "The running server would restart without a key it needs. Set {} in this shell, then try again. Nothing was changed.",
                missing.join(" and ")
            )
            .into());
        }
    }
    if !snapshot.unchanged()? {
        return Err(format!(
            "{} changed after the preview. Nothing was migrated. Run rproxy settings migrate again.",
            path.display()
        )
        .into());
    }
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let backup = back_up(&snapshot, 0, seconds).map_err(|e| {
        format!(
            "The backup failed, so nothing was migrated. {}",
            sentence(e)
        )
    })?;

    snapshot.settings = plan.settings;
    replace(&snapshot, running, &backup, seconds).await?;
    // The work is done, whether or not someone still reads this.
    let _ = writeln!(
        io::stdout(),
        "Migrated {}. The old file is at {}.",
        path.display(),
        backup.display()
    );
    Ok(())
}

/// Save with the server stopped, and start it again whatever happens. Between the
/// two nothing may end this process: not a signal, and not output nobody reads.
async fn replace(
    snapshot: &Snapshot,
    running: bool,
    backup: &Path,
    seconds: u64,
) -> Result<(), String> {
    let stopped = if running {
        match service::hold_signals() {
            Ok(()) => service::command("stop").await,
            Err(error) => Err(error.into()),
        }
    } else {
        Ok(())
    };
    let store = snapshot.path().with_file_name("session-routes.json");
    let saved = match stopped {
        Ok(()) => back_up_sessions(&store, seconds)
            .map_err(|error| {
                format!(
                    "The settings were not migrated. Session backup failed. {}",
                    sentence(error)
                )
            })
            .and_then(|sessions| {
                snapshot
                    .save()
                    .map(|()| sessions)
                    .map_err(|error| failed_save(snapshot, error))
            }),
        Err(error) => Err(format!(
            "The settings were not migrated: {}",
            sentence(error)
        )),
    };
    let started = if running {
        service::command("start").await.map_err(sentence)
    } else {
        Ok(())
    };
    match (saved, started) {
        (Ok(_), Ok(())) => Ok(()),
        (Ok(sessions), Err(error)) => {
            let restore = if let Some(session_backup) = sessions {
                format!(" && cp -p {} {}", quoted(&session_backup), quoted(&store))
            } else {
                String::new()
            };
            Err(format!(
                "The settings were migrated, but the server did not start again. {error} The old file is at {}. Fix the startup problem and run rproxy start to keep the migration. To go back while stopped, run cp -p {} {}{restore} && rproxy start",
                backup.display(),
                quoted(backup),
                quoted(snapshot.path())
            ))
        }
        (Err(problem), started) => {
            let server = match started {
                Ok(()) if running => {
                    " The server runs again on the settings file as it is now.".into()
                }
                Ok(()) => String::new(),
                Err(error) => format!(" The server did not start again: {error}"),
            };
            Err(format!(
                "{problem} A backup of the previewed file is at {}.{server}",
                backup.display()
            ))
        }
    }
}

/// A save can fail after the new file is in place, so only the file can tell.
fn failed_save(snapshot: &Snapshot, error: io::Error) -> String {
    let error = sentence(error);
    let migrated = Snapshot::read(snapshot.path().to_owned())
        .is_ok_and(|now| now.legacy.is_none() && now.settings == snapshot.settings);
    if migrated {
        return format!(
            "The settings were migrated, but the new file may not be safely on disk yet: {error}"
        );
    }
    match snapshot.unchanged() {
        Ok(true) => format!("The settings were not migrated: {error}"),
        Ok(false) => format!(
            "The settings were not migrated: {error} The file now holds something else than the preview was made from."
        ),
        Err(unread) => format!(
            "The settings were not migrated: {error} The file cannot be read now: {}",
            sentence(unread)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{Connection, ConnectionProvider, RouteMode, RouteTarget, Snapshot};
    use serde_json::{Value, json};
    use std::fs;

    fn planned(file: Value) -> Result<Plan, Conflict> {
        plan(&settings_v0::parse(&serde_json::to_vec(&file).unwrap()).unwrap())
    }
    fn meridian(model: &str) -> Value {
        json!({"primary": {"provider": "meridian", "model": model}})
    }
    fn models(plan: &Plan, name: &str) -> Vec<String> {
        let targets = &plan.settings.routes[name].targets;
        targets.iter().map(RouteTarget::to_string).collect()
    }
    fn preview(plan: &Plan) -> String {
        plan.changes.iter().map(|c| format!("{c}\n")).collect()
    }

    #[test]
    fn renames_both_tiers_at_once() {
        let plan = planned(json!({"mode": "saving", "aliases": {
            "ultra": {"primary": {"provider": "meridian", "model": "a"},
                      "fallback": {"provider": "chatgpt", "model": "c"}},
            "genius": meridian("b"), "responsive": {}, "mine": meridian("d")}}))
        .unwrap();
        assert_eq!(models(&plan, "genius"), ["meridian/a", "chatgpt/c"]);
        assert_eq!(models(&plan, "smart"), ["meridian/b"]);
        assert_eq!(models(&plan, "mine"), ["meridian/d"]);
        assert!(!plan.settings.routes.contains_key("ultra"));
        // Every tier has a mode of its own, mapped or not.
        for name in ["genius", "smart", "responsive", "efficient", "mine"] {
            let route = &plan.settings.routes[name];
            assert_eq!(route.mode, Some(RouteMode::Default), "{name}");
        }
        assert_eq!(plan.settings.mode, RouteMode::Saving);
        // The result is a plain version 1 file.
        assert!(plan.settings.v0_aliases.is_none());
        let bytes = serde_json::to_vec(&plan.settings).unwrap();
        assert_eq!(
            serde_json::from_slice::<Settings>(&bytes).unwrap(),
            plan.settings
        );
    }

    #[test]
    fn unmapped_ultra_keeps_genius() {
        for aliases in [
            json!({"genius": meridian("b")}),
            json!({"genius": meridian("b"), "ultra": {}}),
        ] {
            let plan = planned(json!({"aliases": aliases})).unwrap();
            assert_eq!(models(&plan, "genius"), ["meridian/b"]);
            assert_eq!(models(&plan, "smart"), ["meridian/b"]);
            // Nothing was renamed under a running session.
            assert!(!preview(&plan).contains("Restart"), "{}", preview(&plan));
        }
        let plan = planned(json!({"aliases": {"ultra": meridian("a")}})).unwrap();
        assert_eq!(models(&plan, "genius"), ["meridian/a"]);
        assert!(plan.settings.routes["smart"].targets.is_empty());
        let plan = planned(json!({})).unwrap();
        assert_eq!(plan.settings.routes.len(), 4);
        assert_eq!(plan.settings.mapped().count(), 0);
    }

    #[test]
    fn named_routes_rename_with_their_tier() {
        let plan = planned(json!({
            "mode": "intelligent",
            "aliases": {"ultra": meridian("hidden"), "genius": meridian("b")},
            "connections": {"cloud": {"provider": "ollama-cloud", "allow_paid": true, "key_env": "MY_KEY"}},
            "routes": {"ultra": {
                "preferred": [{"connection": "cloud", "model": "a", "effort": "high"}],
                "saving": [{"connection": "cloud", "model": "s"}],
                "policy": {"weekly": 7.0}, "allow_paid": true}},
        }))
        .unwrap();
        let genius = &plan.settings.routes["genius"];
        assert_eq!(genius.targets[0].effort.as_deref(), Some("high"));
        assert_eq!(genius.saving.as_ref().unwrap()[0].model, "s");
        assert_eq!((genius.policy.weekly, genius.allow_paid), (7.0, true));
        // A named route goes on following the global mode.
        assert_eq!(genius.mode, None);
        assert_eq!(models(&plan, "smart"), ["meridian/b"]);
        let text = preview(&plan);
        assert!(text.contains("Dropped: alias ultra"), "{text}");
        for detail in [
            "effort high",
            "saving: cloud/s",
            "mode intelligent",
            "may spend money",
        ] {
            assert!(text.contains(detail), "{detail}: {text}");
        }
        assert!(text.contains("Restart"), "{text}");

        // A named `genius` moves too, and is copied like an alias.
        let route = json!({"genius": {"preferred": [{"connection": "cloud", "model": "b"}]}});
        let file = |ultra: Value| {
            json!({"connections": {"cloud": {"provider": "ollama-cloud"}},
                   "aliases": {"ultra": ultra}, "routes": route})
        };
        let plan = planned(file(meridian("a"))).unwrap();
        assert_eq!(models(&plan, "genius"), ["meridian/a"]);
        assert_eq!(models(&plan, "smart"), ["cloud/b"]);
        let plan = planned(file(json!({}))).unwrap();
        assert_eq!(models(&plan, "genius"), ["cloud/b"]);
        assert_eq!(models(&plan, "smart"), ["cloud/b"]);
    }

    #[test]
    fn existing_smart_conflicts() {
        let error = planned(json!({"aliases": {"smart": meridian("s"), "genius": meridian("b")}}))
            .unwrap_err()
            .to_string();
        assert!(error.contains("smart"), "{error}");
        assert!(error.contains("Rename aliases.smart"), "{error}");
    }

    #[test]
    fn conflicting_named_routes_stop() {
        let file = |mode: &str, name: &str, route: Value| {
            json!({"mode": mode,
                   "connections": {"cloud": {"provider": "ollama-cloud"}, "gpt": {"provider": "chatgpt"}},
                   "aliases": {"smart": {}},
                   "routes": {name: route}})
        };
        let one = json!([{"connection": "cloud", "model": "a"}]);
        let two =
            json!([{"connection": "cloud", "model": "a"}, {"connection": "cloud", "model": "b"}]);
        for (mode, name, route, expected) in [
            (
                "default",
                "smart",
                json!({"preferred": one}),
                &["Rename aliases.smart and routes.smart"][..],
            ),
            (
                "default",
                "genius",
                json!({"preferred": two, "mode": "pinned"}),
                &[
                    "routes.genius",
                    "2 targets",
                    "routes.genius.preferred",
                    "routes.genius.mode",
                ],
            ),
            (
                "pinned",
                "x",
                json!({"preferred": two}),
                &["routes.x", "global mode", "routes.x.preferred"],
            ),
            (
                "default",
                "x",
                json!({"preferred": one, "saving": [{"connection": "gpt", "model": "auto"}]}),
                &["routes.x", "auto", "routes.x.saving[0].model"],
            ),
        ] {
            let mut file = file(mode, name, route);
            if name != "smart" {
                file["aliases"] = json!({});
            }
            let error = planned(file).unwrap_err().to_string();
            for part in expected {
                assert!(error.contains(part), "{part}: {error}");
            }
        }
        // One target is what pinned means, and a route may have a mode of its own.
        let mut allowed = file("pinned", "x", json!({"preferred": one}));
        allowed["aliases"] = json!({});
        planned(allowed.clone()).unwrap();
        allowed["routes"]["x"] = json!({"preferred": two, "mode": "default"});
        planned(allowed).unwrap();
    }

    #[test]
    fn preview_lists_dropped_alias_api_change_and_client_pins() {
        let plan = planned(json!({
            "aliases": {
                "ultra": meridian("a"), "genius": meridian("gpt-seat"), "empty": {},
                "cloud-model": meridian("hidden"),
            },
            "connections": {
                "meridian": {"provider": "meridian", "profile": "work"},
                "cloud": {"provider": "ollama-cloud", "key_env": "FIXTURE_KEY"},
                "go": {"provider": "opencode-go"},
            },
            "routes": {
                "cloud-model": {"preferred": [{"connection": "cloud", "model": "m"}]},
                "mixed": {"preferred": [{"connection": "cloud", "model": "m"}, {"connection": "go", "model": "n"}]},
            },
        }))
        .unwrap();
        assert!(!plan.settings.routes.contains_key("empty"));
        assert_eq!(models(&plan, "cloud-model"), ["cloud/m"]);
        assert_eq!(
            plan.settings.connections["meridian-2"],
            Connection::new(ConnectionProvider::Meridian)
        );
        assert_eq!(
            preview(&plan),
            "\
cloud-model: unchanged, cloud/m [Messages API]
efficient: not mapped
genius (from ultra)
  before: meridian/gpt-seat [Messages API]
  after:  meridian-2/a [Messages API]
mixed: the API changes
  before: cloud/m, go/n [Responses API]
  after:  cloud/m, go/n [Messages API]
responsive: not mapped
smart (from genius)
  before: not mapped
  after:  meridian-2/gpt-seat [Responses API]
Dropped: alias cloud-model (meridian/hidden), because the route of the same name hides it.
Dropped: alias empty, because it has no target.
New connection meridian-2: aliases used plain meridian, and the name meridian is taken by a connection with its own options.
A client set to genius got meridian/gpt-seat [Messages API] and will get meridian-2/a [Messages API].
A client set to ultra keeps meridian-2/a [Messages API], for now through a hidden name for genius. Select genius instead.
Restart client sessions that run on ultra or genius.
"
        );
    }

    #[test]
    fn needed_keys_are_those_of_used_connections() {
        let plan = planned(json!({
            "connections": {
                "a": {"provider": "ollama-cloud"}, "b": {"provider": "opencode-go", "key_env": "MINE"},
                "unused": {"provider": "opencode-go"}, "m": {"provider": "meridian"},
            },
            "routes": {"x": {"preferred": [{"connection": "a", "model": "m"}, {"connection": "m", "model": "m"}],
                             "saving": [{"connection": "b", "model": "m"}]}},
        }))
        .unwrap();
        let keys: Vec<_> = needed_keys(&plan.settings).into_iter().collect();
        assert_eq!(keys, ["MINE", "OLLAMA_API_KEY"]);
    }

    #[test]
    fn backup_is_exact_and_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, "{ }\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        }
        let snapshot = Snapshot::read(path.clone()).unwrap();
        let backup = back_up(&snapshot, 0, 7).unwrap();
        assert_eq!(backup, dir.path().join("settings.v0.7.json"));
        assert_eq!(fs::read(&backup).unwrap(), b"{ }\n");
        assert_eq!(
            fs::metadata(&backup).unwrap().permissions(),
            fs::metadata(&path).unwrap().permissions()
        );
        fs::write(&backup, "older").unwrap();
        let error = back_up(&snapshot, 0, 7).unwrap_err().to_string();
        assert!(error.contains("settings.v0.7.json"), "{error}");
        assert_eq!(fs::read(&backup).unwrap(), b"older");
    }

    #[tokio::test]
    async fn v2_cutover_backs_up_previewed_bytes_and_refuses_a_stale_draft() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let initial = b"{ \"version\": 2 }\n";
        fs::write(&path, initial).unwrap();

        let mut draft = Snapshot::read(path.clone()).unwrap();
        draft.settings.mode = RouteMode::Intelligent;
        let backup = save_v2_cutover(&draft).await.unwrap().unwrap();
        assert_eq!(fs::read(&backup).unwrap(), initial);
        assert!(
            backup
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("settings.v2.")
        );
        assert_eq!(
            Snapshot::read(path.clone()).unwrap().settings.mode,
            RouteMode::Intelligent
        );

        let edited = b"{ \"version\": 2, \"mode\": \"spread\" }\n";
        fs::write(&path, edited).unwrap();
        assert!(save_v2_cutover(&draft).await.is_err());
        assert_eq!(fs::read(&path).unwrap(), edited);
        assert_eq!(
            fs::read_dir(dir.path())
                .unwrap()
                .filter_map(Result::ok)
                .filter(|file| file
                    .file_name()
                    .to_string_lossy()
                    .starts_with("settings.v2."))
                .count(),
            1
        );
    }

    #[test]
    fn a_failed_save_is_described_by_what_the_file_holds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let old = r#"{"aliases":{"ultra":{"primary":{"provider":"meridian","model":"a"}}}}"#;
        fs::write(&path, old).unwrap();
        let mut snapshot = Snapshot::read(path.clone()).unwrap();
        snapshot.settings = plan(&snapshot.legacy.take().unwrap()).unwrap().settings;
        let explain = || failed_save(&snapshot, io::Error::other("fixture reason"));

        let text = explain();
        assert!(
            text.contains("were not migrated: fixture reason."),
            "{text}"
        );
        // The error came after the new file was in place.
        fs::write(&path, serde_json::to_vec(&snapshot.settings).unwrap()).unwrap();
        let text = explain();
        assert!(text.contains("The settings were migrated, but"), "{text}");
        assert!(text.contains("fixture reason."), "{text}");
        // Someone else's file is neither.
        for other in [r#"{"version":1}"#, "{}", "broken"] {
            fs::write(&path, other).unwrap();
            let text = explain();
            assert!(text.contains("were not migrated"), "{text}");
            assert!(text.contains("holds something else"), "{text}");
        }
    }
}
