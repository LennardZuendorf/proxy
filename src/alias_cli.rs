use std::error::Error;

use serde::Serialize;
use serde_json::json;

use crate::settings::{self, Alias, DEFAULT_ALIASES, Settings, Snapshot, Target, TargetEdit};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub fn table(settings: &Settings) {
    println!("{:<20} {:<38} FALLBACK", "ALIAS", "PRIMARY");
    for (name, alias) in &settings.aliases {
        println!(
            "{name:<20} {:<38} {}",
            display(&alias.primary),
            display(&alias.fallback)
        );
    }
}

fn display(target: &Option<Target>) -> String {
    target
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_else(|| "—".into())
}

fn alias_label(name: &str) -> &str {
    DEFAULT_ALIASES
        .iter()
        .find(|(id, _)| *id == name)
        .map_or(name, |(_, label)| *label)
}

fn row(name: &str, alias: &Alias) -> serde_json::Value {
    json!({"id":name, "label":alias_label(name), "status":if alias.primary.is_some() { "mapped" } else { "unmapped" }, "primary":alias.primary, "fallback":alias.fallback, "transport":alias.transport()})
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
    crate::routing::alias_names(settings).into_iter().map(|id| {
        let label = if settings.routes.contains_key(id) {
            id
        } else {
            alias_label(id)
        };
        let transport = if crate::routing::messages_alias(settings, id) {
            "anthropic-messages"
        } else {
            "openai-responses"
        };
        CatalogModel {
            id,
            label,
            capabilities: CatalogCapabilities {
                transports: [transport],
            },
        }
    })
}

pub fn run(command: &str, args: &[String]) -> Result<()> {
    let mut snapshot = Snapshot::read(settings::path()?)?;
    match (command, args) {
        ("aliases", []) => { table(&snapshot.settings); Ok(()) }
        ("aliases", [flag]) if flag == "--json" => {
            let addr = crate::address("PROXY_ADDR", "127.0.0.1:8788")?;
            let rows: Vec<_> = snapshot.settings.aliases.iter().filter(|(name, _)| !snapshot.settings.routes.contains_key(*name)).map(|(name, alias)| row(name, alias)).collect();
            println!("{}", serde_json::to_string(&json!({"schema_version":1,"gateway":format!("http://{addr}"),"aliases":rows}))?);
            Ok(())
        }
        ("aliases", [flag]) if flag == "--catalog" => {
            let addr = crate::address("PROXY_ADDR", "127.0.0.1:8788")?;
            let models = catalog(&snapshot.settings).collect::<Vec<_>>();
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
            let mut primary = None;
            let mut fallback = None;
            let mut dry_run = false;
            let mut i = 0;
            while i < flags.len() {
                match flags[i].as_str() {
                    "--primary" if primary.is_none() => { i += 1; primary = Some(TargetEdit::Set(Target::parse(flags.get(i).ok_or("Missing primary target")?)?)); }
                    "--fallback" if fallback.is_none() => { i += 1; fallback = Some(TargetEdit::Set(Target::parse(flags.get(i).ok_or("Missing fallback target")?)?)); }
                    "--no-fallback" if fallback.is_none() => fallback = Some(TargetEdit::Clear),
                    "--dry-run" if !dry_run => dry_run = true,
                    _ => return Err("Invalid or conflicting alias flags".into()),
                }
                i += 1;
            }
            if primary.is_none() && fallback.is_none() { return Err("An edit flag is required".into()); }
            if !snapshot.settings.aliases.contains_key(name) && primary.is_none() { return Err("A new alias requires a primary".into()); }
            snapshot.settings.set_alias(name, primary.unwrap_or(TargetEdit::Keep), fallback.unwrap_or(TargetEdit::Keep))?;
            table(&snapshot.settings);
            if !dry_run { snapshot.save()?; println!("Saved {name}."); }
            Ok(())
        }
        _ => Err("Usage: rproxy aliases [--json | --catalog | defaults [--dry-run]] | alias set ALIAS [--primary PROVIDER/MODEL] [--fallback PROVIDER/MODEL | --no-fallback] [--dry-run]".into()),
    }
}

fn defaults(mut snapshot: Snapshot, dry_run: bool) -> Result<()> {
    let changes = snapshot.settings.add_missing_defaults();
    for (name, added) in &changes {
        println!("{} {name}", if *added { "Add" } else { "Skip" });
    }
    if !dry_run && changes.iter().any(|(_, added)| *added) {
        snapshot.save()?;
    }
    Ok(())
}
