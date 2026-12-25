use std::error::Error;

use serde::Serialize;
use serde_json::json;

use crate::{
    config_cli::shown_target,
    settings::{self, RouteConfig, Settings, Snapshot, TIERS, Target},
    settings_shape::{looks_like_key, shown},
    settings_v0,
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub fn table(settings: &Settings) {
    println!("{:<20} {:<38} FALLBACK", "ALIAS", "PRIMARY");
    for (name, route) in &settings.routes {
        let [primary, fallback] = columns(route).map(|column| column.unwrap_or_else(|| "—".into()));
        println!("{:<20} {primary:<38} {fallback}", shown(name));
    }
}

/// The first target, and the ones after it in fallback order.
pub(crate) fn columns(route: &RouteConfig) -> [Option<String>; 2] {
    let (primary, fallbacks) = match route.targets.split_first() {
        Some((primary, fallbacks)) => (Some(primary), fallbacks),
        None => (None, &[][..]),
    };
    let names: Vec<_> = fallbacks.iter().map(shown_target).collect();
    [
        primary.map(shown_target),
        (!names.is_empty()).then(|| names.join(", ")),
    ]
}

pub(crate) fn transport(settings: &Settings, name: &str) -> Option<&'static str> {
    let (_, route) = settings.resolve(name)?;
    (!route.targets.is_empty()).then(|| {
        if settings.speaks_messages(name) {
            "anthropic-messages"
        } else {
            "openai-responses"
        }
    })
}

fn label<'a>(settings: &Settings, name: &'a str) -> &'a str {
    let labels: &[_] = if settings.is_v0_alias(name) {
        &settings_v0::DEFAULT_ALIASES
    } else if settings.v0_aliases.is_none() {
        &TIERS
    } else {
        &[]
    };
    labels
        .iter()
        .find(|(id, _)| *id == name)
        .map_or(name, |(_, label)| *label)
}

/// The `aliases --json` form of a route. Released plugins reject the whole list
/// if one row breaks their rules, so a route that cannot follow them is left out.
fn row(settings: &Settings, name: &str, route: &RouteConfig) -> Option<serde_json::Value> {
    // Omit unsafe legacy IDs instead of giving clients a redacted ID to call.
    if route.saving.is_some()
        || route.targets.len() > 2
        || looks_like_key(name)
        || route
            .targets
            .iter()
            .any(|target| looks_like_key(&target.model))
    {
        return None;
    }
    let targets = route
        .targets
        .iter()
        .map(|target| settings.shorthand(target))
        .collect::<Option<Vec<Target>>>()?;
    let (primary, fallback) = (targets.first(), targets.get(1));
    let transport = transport(settings, name);
    // The plugins derive the transport from the providers alone. In a 0.3.0
    // file a named route may also hold what an alias never could.
    let expected = primary.map(|_| {
        if targets
            .iter()
            .all(|t| t.provider == settings::Provider::Meridian)
        {
            "anthropic-messages"
        } else {
            "openai-responses"
        }
    });
    if transport != expected
        || (primary.is_some() && primary == fallback)
        || targets
            .iter()
            .any(|t| t.model == "auto" && t.provider == settings::Provider::Chatgpt)
    {
        return None;
    }
    Some(json!({
        "id": name,
        "label": label(settings, name),
        "status": if primary.is_some() { "mapped" } else { "unmapped" },
        "primary": primary,
        "fallback": fallback,
        "transport": transport,
    }))
}

#[derive(Serialize)]
pub(crate) struct CatalogModel<'a> {
    pub id: &'a str,
    label: &'a str,
    capabilities: CatalogCapabilities,
}

#[derive(Serialize)]
struct CatalogCapabilities {
    transports: [&'static str; 1],
}

impl CatalogModel<'_> {
    pub(crate) fn transport(&self) -> &'static str {
        self.capabilities.transports[0]
    }
}

pub(crate) fn catalog(settings: &Settings) -> impl Iterator<Item = CatalogModel<'_>> {
    settings.mapped().filter_map(|id| {
        Some(CatalogModel {
            id,
            label: label(settings, id),
            capabilities: CatalogCapabilities {
                transports: [transport(settings, id)?],
            },
        })
    })
}

pub fn run(command: &str, args: &[String]) -> Result<()> {
    let mut snapshot = Snapshot::read(settings::path()?)?;
    match (command, args) {
        ("aliases", []) => { table(&snapshot.settings); Ok(()) }
        ("aliases", [flag]) if flag == "--json" => {
            let addr = crate::address("PROXY_ADDR", "127.0.0.1:8788")?;
            let rows: Vec<_> = snapshot.settings.routes.iter().filter_map(|(name, route)| row(&snapshot.settings, name, route)).collect();
            println!("{}", serde_json::to_string(&json!({"schema_version":1,"gateway":format!("http://{addr}"),"aliases":rows}))?);
            Ok(())
        }
        ("aliases", [flag]) if flag == "--catalog" => {
            let addr = crate::address("PROXY_ADDR", "127.0.0.1:8788")?;
            let models = catalog(&snapshot.settings).filter(|m| !looks_like_key(m.id)).collect::<Vec<_>>();
            let value = json!({
                "schema_version": 1,
                "gateway": format!("http://{addr}"),
                "models": models,
            });
            println!("{}", serde_json::to_string(&value)?);
            Ok(())
        }
        ("aliases", [action]) if action == "defaults" => defaults(snapshot, false),
        ("aliases", [action, flag]) if action == "defaults" && flag == "--dry-run" => defaults(snapshot, true),
        ("alias", [action, name, flags @ ..]) if action == "set" => {
            snapshot.check_writable()?;
            let mut primary = None;
            let mut fallback = None;
            let mut dry_run = false;
            let mut i = 0;
            while i < flags.len() {
                match flags[i].as_str() {
                    "--primary" if primary.is_none() => { i += 1; primary = Some(Some(snapshot.settings.parse_target(flags.get(i).ok_or("Missing primary target")?)?)); }
                    "--fallback" if fallback.is_none() => { i += 1; fallback = Some(Some(snapshot.settings.parse_target(flags.get(i).ok_or("Missing fallback target")?)?)); }
                    "--no-fallback" if fallback.is_none() => fallback = Some(None),
                    "--dry-run" if !dry_run => dry_run = true,
                    _ => return Err("Invalid or conflicting alias flags".into()),
                }
                i += 1;
            }
            if primary.is_none() && fallback.is_none() { return Err("An edit flag is required".into()); }
            if !snapshot.settings.routes.contains_key(name) && primary.is_none() { return Err("A new alias requires a primary".into()); }
            snapshot.settings.edit_pair(name, [primary, fallback])?;
            table(&snapshot.settings);
            if !dry_run { snapshot.save()?; println!("Saved {name}."); }
            Ok(())
        }
        _ => Err("Usage: rproxy aliases [--json | --catalog | defaults [--dry-run]] | alias set ALIAS [--primary PROVIDER/MODEL] [--fallback PROVIDER/MODEL | --no-fallback] [--dry-run]".into()),
    }
}

fn defaults(mut snapshot: Snapshot, dry_run: bool) -> Result<()> {
    snapshot.check_writable()?;
    let changes = snapshot.settings.add_missing_tiers();
    for (name, added) in &changes {
        println!("{} {name}", if *added { "Add" } else { "Skip" });
    }
    if !dry_run && changes.iter().any(|(_, added)| *added) {
        snapshot.save()?;
    }
    Ok(())
}
