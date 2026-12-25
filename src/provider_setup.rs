use crate::{
    address, chatgpt, meridian,
    settings::{self, Provider, Settings, Snapshot, Target, TargetEdit},
};
use axum::http::{HeaderValue, StatusCode};
use hyper_util::{client::legacy::Client, rt::TokioExecutor};
use rig_core::catalog::Catalog;
use serde::Serialize;
use std::{
    collections::BTreeMap,
    error::Error,
    io::{self, IsTerminal, Write},
};
type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Serialize)]
pub struct ProviderDiscovery {
    id: Provider,
    detected: bool,
    status: &'static str,
    models: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model_kind: Option<&'static str>,
    #[serde(skip)]
    suggestions: BTreeMap<&'static str, String>,
    #[serde(skip)]
    cli_present: bool,
}

fn executable(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|p| {
            let file = p.join(name);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.metadata()
                    .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            }
            #[cfg(not(unix))]
            {
                file.is_file()
            }
        })
    })
}

/// A bare family name, or a `claude-` model ID that carries it.
pub(crate) fn in_family(id: &str, family: &str) -> bool {
    let mut parts = id.split('-');
    id == family || (parts.next() == Some("claude") && parts.any(|part| part == family))
}

pub fn meridian_suggestions(ids: &[String]) -> BTreeMap<&'static str, String> {
    let mut result = BTreeMap::new();
    for (alias, family) in [
        ("genius", "fable"),
        ("smart", "opus"),
        ("responsive", "sonnet"),
        ("efficient", "haiku"),
    ] {
        let mut candidates: Vec<(&String, bool, Vec<u64>, u64)> = ids
            .iter()
            .filter_map(|id| {
                if id.len() > 256 || !id.bytes().all(|b| b.is_ascii_graphic()) {
                    return None;
                }
                if !in_family(id, family) {
                    return None;
                }
                if id == family {
                    return Some((id, true, vec![], 0));
                }
                let parts: Vec<_> = id.split('-').collect();
                let mut numbers: Vec<u64> = parts
                    .iter()
                    .skip(1)
                    .filter_map(|p| p.parse().ok())
                    .collect();
                let date = if parts
                    .last()
                    .is_some_and(|p| p.len() == 8 && p.bytes().all(|b| b.is_ascii_digit()))
                {
                    numbers.pop().unwrap()
                } else {
                    0
                };
                Some((id, false, numbers, date))
            })
            .collect();
        candidates.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| b.3.cmp(&a.3))
                .then_with(|| a.0.cmp(b.0))
        });
        if let Some((id, _, _, _)) = candidates.first() {
            result.insert(alias, (*id).clone());
        }
    }
    result
}

pub async fn discover(requested: Option<Provider>) -> Result<Vec<ProviderDiscovery>> {
    let mut rows = vec![];
    if requested.is_none_or(|p| p == Provider::Meridian) {
        let addr = address("MERIDIAN_ADDR", "127.0.0.1:3456")?;
        if addr.port() == 0 {
            return Err("MERIDIAN_ADDR requires a nonzero port".into());
        }
        let key = match std::env::var("MERIDIAN_API_KEY") {
            Ok(s) if !s.is_empty() => {
                Some(HeaderValue::from_str(&s).map_err(|_| "Invalid MERIDIAN_API_KEY")?)
            }
            Ok(_) | Err(std::env::VarError::NotPresent) => None,
            Err(_) => return Err("Invalid MERIDIAN_API_KEY".into()),
        };
        let client = Client::builder(TokioExecutor::new())
            .retry_canceled_requests(false)
            .build_http();
        let (status, models) = match meridian::catalog(&client, addr, key.as_ref()).await {
            Ok(v) if v.is_empty() => ("empty", v),
            Ok(v) => ("available", v),
            Err(e)
                if matches!(
                    meridian::catalog_status(&e),
                    StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
                ) =>
            {
                ("authentication_required", vec![])
            }
            Err(e) if e.kind() == io::ErrorKind::InvalidData => ("invalid_catalog", vec![]),
            Err(_) => ("unreachable", vec![]),
        };
        let cli_present = executable("meridian");
        let detected = cli_present || matches!(status, "available" | "empty");
        let suggestions = meridian_suggestions(&models);
        rows.push(ProviderDiscovery {
            id: Provider::Meridian,
            detected,
            status,
            models,
            model_kind: None,
            suggestions,
            cli_present,
        });
    }
    if requested.is_none_or(|p| p == Provider::Chatgpt) {
        let status = chatgpt::saved_login_status();
        rows.push(ProviderDiscovery {
            id: Provider::Chatgpt,
            detected: status == "saved_login_present",
            status,
            models: Catalog::builtin()
                .iter()
                .filter(|m| m.provider.vendor() == "chatgpt")
                .map(|m| m.id.clone())
                .collect(),
            model_kind: Some("candidate"),
            suggestions: BTreeMap::new(),
            cli_present: false,
        });
    }
    Ok(rows)
}

fn prompt(s: &str) -> Result<String> {
    print!("{s} ");
    io::stdout().flush()?;
    let mut v = String::new();
    if io::stdin().read_line(&mut v)? == 0 {
        return Err("Input closed".into());
    }
    Ok(v.trim().to_owned())
}
fn show(rows: &[ProviderDiscovery]) -> Result<()> {
    for r in rows {
        println!(
            "{}: {} (detected: {}){}",
            r.id,
            r.status,
            r.detected,
            if r.model_kind.is_some() {
                " — candidate models"
            } else {
                ""
            }
        );
        for id in &r.models {
            println!("  {}", id.escape_default());
        }
        if r.id == Provider::Chatgpt && r.status != "saved_login_present" {
            println!("Connect with rproxy login chatgpt.");
        }
        if r.id == Provider::Meridian && r.cli_present && r.status == "unreachable" {
            let addr = address("MERIDIAN_ADDR", "127.0.0.1:3456")?;
            println!(
                "Meridian is unreachable at {addr}. Start meridian in a second terminal and retry rproxy provider connect meridian."
            );
            if addr.to_string() != "127.0.0.1:3456" {
                println!(
                    "Start with MERIDIAN_HOST={} MERIDIAN_PORT={} meridian",
                    addr.ip(),
                    addr.port()
                );
            }
        }
    }
    Ok(())
}
pub async fn command(requested: Option<Provider>) -> Result<()> {
    let snapshot = Snapshot::read(settings::path()?)?;
    let providers = discover(requested).await?;
    wizard(snapshot, &providers)
}
pub async fn models(json: bool) -> Result<()> {
    let rows = discover(None).await?;
    if json {
        let mut out = io::stdout().lock();
        serde_json::to_writer(
            &mut out,
            &serde_json::json!({"schema_version":1,"providers":rows}),
        )?;
        writeln!(out)?;
    } else {
        show(&rows)?;
    }
    Ok(())
}
fn resolve_target(
    settings: &Settings,
    input: &str,
    models: &[String],
    default: Provider,
) -> Result<TargetEdit> {
    let model = if let Ok(index) = input.parse::<usize>() {
        Some(
            models
                .get(index.checked_sub(1).ok_or("Unknown model number")?)
                .ok_or("Unknown model number")?
                .clone(),
        )
    } else if models.iter().any(|id| id == input) {
        Some(input.to_owned())
    } else {
        None
    };
    let target = if let Some(model) = model {
        Target {
            provider: default,
            model,
        }
        .into()
    } else if input.contains('/') {
        settings.parse_target(input)?
    } else {
        Target {
            provider: default,
            model: input.to_owned(),
        }
        .into()
    };
    let model = target.model();
    // Saving checks the model of a named connection.
    let bad_auto = matches!(&target, TargetEdit::Provider(t)
        if t.model == "auto" && t.provider != Provider::Meridian);
    if model.is_empty()
        || model.len() > 256
        || !model.bytes().all(|b| b.is_ascii_graphic())
        || bad_auto
    {
        return Err("Invalid model ID".into());
    }
    Ok(target)
}
fn select_target(
    settings: &Settings,
    rows: &[ProviderDiscovery],
    default: Provider,
) -> Result<TargetEdit> {
    let models = rows
        .iter()
        .find(|r| r.id == default)
        .map(|r| r.models.as_slice())
        .unwrap_or_default();
    for (index, id) in models.iter().enumerate() {
        println!("  {}. {}", index + 1, id.escape_default());
    }
    loop {
        let input = prompt(&format!(
            "Provider/model, model number or ID (default provider {default}):"
        ))?;
        match resolve_target(settings, &input, models, default) {
            Ok(target) => return Ok(target),
            Err(error) => println!("{error}. Try again."),
        }
    }
}
pub fn wizard(mut snapshot: Snapshot, providers: &[ProviderDiscovery]) -> Result<()> {
    show(providers)?;
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        println!("Scripted preview: rproxy alias set genius --primary meridian/fable --dry-run");
        return Ok(());
    }
    snapshot.check_writable()?;
    let before = snapshot.settings.clone();
    loop {
        println!("Staged routes:");
        crate::alias_cli::table(&snapshot.settings);
        println!(
            "Providers: {}",
            providers
                .iter()
                .map(|p| p.id.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
        let choice = prompt("Choose provider, [f]inish, or [q] cancel:")?;
        if matches!(choice.as_str(), "q" | "cancel") {
            println!("Cancelled.");
            return Ok(());
        }
        if matches!(choice.as_str(), "f" | "finish") {
            break;
        }
        let Some(row) = providers.iter().find(|p| p.id.to_string() == choice) else {
            println!("Unknown provider.");
            continue;
        };
        loop {
            println!("{} proposals:", row.id);
            for (name, model) in &row.suggestions {
                if unmapped(&snapshot.settings, name) {
                    println!("  {name} → {}/{model}", row.id);
                }
            }
            let action =
                prompt("[a]ccept proposals, [e]dit route, [n]ew route, [s]kip/back, [q] cancel:")?;
            match action.as_str() {
                "q" | "cancel" => {
                    println!("Cancelled.");
                    return Ok(());
                }
                "s" | "skip" | "back" => break,
                "a" | "accept" => {
                    for (name, model) in &row.suggestions {
                        if unmapped(&snapshot.settings, name) {
                            let target = Target {
                                provider: row.id,
                                model: model.clone(),
                            };
                            snapshot
                                .settings
                                .edit_pair(name, [Some(Some(target.into())), None])?;
                        }
                    }
                }
                "e" | "edit" | "n" | "new" => {
                    let name = prompt("Route name:")?;
                    if action == "e" || action == "edit" {
                        if !snapshot.settings.routes.contains_key(&name) {
                            println!("Unknown route.");
                            continue;
                        }
                    } else if snapshot.settings.routes.contains_key(&name) {
                        println!("Route already exists.");
                        continue;
                    }
                    let edit = prompt("Primary: [s]et, [k]eep, [c]lear:")?;
                    let primary = match edit.as_str() {
                        "s" | "set" => {
                            Some(Some(select_target(&snapshot.settings, providers, row.id)?))
                        }
                        "c" | "clear" => Some(None),
                        "" | "k" | "keep" => None,
                        _ => {
                            println!("Unknown action.");
                            continue;
                        }
                    };
                    let fallback = match prompt("Fallback: [s]et, [k]eep, [c]lear:")?.as_str() {
                        "s" | "set" => {
                            Some(Some(select_target(&snapshot.settings, providers, row.id)?))
                        }
                        "c" | "clear" => Some(None),
                        "" | "k" | "keep" => None,
                        _ => {
                            println!("Unknown action.");
                            continue;
                        }
                    };
                    if let Err(e) = snapshot.settings.edit_pair(&name, [primary, fallback]) {
                        println!("{e}");
                    }
                }
                _ => println!("Unknown action."),
            }
        }
    }
    println!("Before:");
    preview(&before);
    println!("After:");
    preview(&snapshot.settings);
    if snapshot.settings == before {
        println!("No changes.");
        return Ok(());
    }
    if matches!(prompt("Save these routes? [y/N]:")?.as_str(), "y" | "yes") {
        snapshot.save()?;
        println!("Saved routes.");
    } else {
        println!("Cancelled.");
    }
    Ok(())
}
fn unmapped(settings: &settings::Settings, name: &str) -> bool {
    settings
        .routes
        .get(name)
        .is_none_or(|route| route.targets.is_empty())
}
fn preview(settings: &settings::Settings) {
    for (name, route) in &settings.routes {
        let [primary, fallback] = crate::alias_cli::columns(route);
        println!(
            "{name}: primary={} fallback={} transport={}",
            primary.as_deref().unwrap_or("unmapped"),
            fallback.as_deref().unwrap_or("none"),
            crate::alias_cli::transport(settings, name).unwrap_or("none")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn suggest(ids: &[&str]) -> BTreeMap<&'static str, String> {
        meridian_suggestions(&ids.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }
    #[test]
    fn catalog_ids_with_slashes_keep_selected_provider() {
        let settings = Settings::default();
        let models = vec!["chatgpt/foo".to_owned()];
        for input in ["1", "chatgpt/foo"] {
            let target = resolve_target(&settings, input, &models, Provider::Meridian).unwrap();
            let expected = Target {
                provider: Provider::Meridian,
                model: "chatgpt/foo".into(),
            };
            assert_eq!(target, TargetEdit::Provider(expected));
        }
        assert!(resolve_target(&settings, "2", &models, Provider::Meridian).is_err());
    }
    #[test]
    fn matches_families_and_orders_versions_and_dates() {
        let bare = ["fable", "opus", "sonnet", "haiku"];
        let expected = suggest(&bare);
        assert_eq!(expected["genius"], "fable");
        assert_eq!(expected["smart"], "opus");
        assert_eq!(expected["responsive"], "sonnet");
        assert_eq!(expected["efficient"], "haiku");
        assert_eq!(suggest(&["haiku", "sonnet", "opus", "fable"]), expected);
        assert!(suggest(&[]).is_empty());
        assert!(
            suggest(&[
                "auto",
                "unrelated-opus",
                "claude-opuslike-99",
                "claude-opus-4-\x1b[31m"
            ])
            .is_empty()
        );
        assert_eq!(suggest(&["sonnet", "haiku"]).len(), 2);
        let ids = [
            "claude-opus-4-9",
            "claude-opus-4-10-20260101",
            "claude-4-10-opus-20260202",
        ];
        assert_eq!(suggest(&ids)["smart"], "claude-4-10-opus-20260202");
        assert_eq!(suggest(&[ids[2], ids[1], ids[0]]), suggest(&ids));
        assert_eq!(suggest(&["claude-opus-4-10", "opus"])["smart"], "opus");
        assert_eq!(
            suggest(&["claude-opus-4-10", "claude-4-10-opus"])["smart"],
            "claude-4-10-opus"
        );
    }
}
