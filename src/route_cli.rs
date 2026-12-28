use std::{error::Error, ffi::OsString, time::Duration};

use rig_reqwest::reqwest::{self, Url};
use serde_json::Value;

use crate::{quota_identity, say, settings_shape::redact_targets};

const USAGE: &str = "Usage: rproxy route explain ROUTE [--mode MODE] [--protocol messages|responses] [--tools] [--json] | rproxy route sessions [--json]";

struct Command {
    alias: Option<String>,
    mode: Option<String>,
    protocol: Option<String>,
    tools: bool,
    json: bool,
}

impl Command {
    fn path(&self) -> String {
        let mut url = Url::parse("http://localhost/internal/routes/").unwrap();
        url.set_path(if self.alias.is_some() {
            "/internal/routes/explain"
        } else {
            "/internal/routes/sessions"
        });
        if let Some(alias) = &self.alias {
            let mut query = url.query_pairs_mut();
            query.append_pair("alias", alias);
            if let Some(mode) = &self.mode {
                query.append_pair("mode", mode);
            }
            if let Some(protocol) = &self.protocol {
                query.append_pair("protocol", protocol);
            }
            if self.tools {
                query.append_pair("tools", "true");
            }
        }
        match url.query() {
            Some(query) => format!("{}?{query}", url.path()),
            None => url.path().to_owned(),
        }
    }
}

fn parse(args: impl Iterator<Item = OsString>) -> Result<Command, Box<dyn Error>> {
    let mut args = args
        .map(|arg| arg.into_string().map_err(|_| USAGE))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter();
    let action = args.next().ok_or(USAGE)?;
    let alias = match action.as_str() {
        "explain" => {
            let alias = args.next().ok_or(USAGE)?;
            if alias.is_empty() || alias.starts_with('-') {
                return Err(USAGE.into());
            }
            Some(alias)
        }
        "sessions" => None,
        _ => return Err(USAGE.into()),
    };
    let mut cmd = Command {
        alias,
        mode: None,
        protocol: None,
        tools: false,
        json: false,
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" if !cmd.json => cmd.json = true,
            "--mode" if cmd.alias.is_some() && cmd.mode.is_none() => {
                let mode = args.next().ok_or(USAGE)?;
                if !matches!(
                    mode.as_str(),
                    "default" | "pinned" | "intelligent" | "saving" | "spread"
                ) {
                    return Err(USAGE.into());
                }
                cmd.mode = Some(mode);
            }
            "--protocol" if cmd.alias.is_some() && cmd.protocol.is_none() => {
                let protocol = args.next().ok_or(USAGE)?;
                if !matches!(protocol.as_str(), "messages" | "responses") {
                    return Err(USAGE.into());
                }
                cmd.protocol = Some(protocol);
            }
            "--tools" if cmd.alias.is_some() && !cmd.tools => cmd.tools = true,
            _ => return Err(USAGE.into()),
        }
    }
    Ok(cmd)
}

pub async fn command(args: impl Iterator<Item = OsString>) -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = args.collect();
    let diagnostics = args
        .first()
        .is_some_and(|a| a == "explain" || a == "sessions");
    if !diagnostics || args.iter().any(|arg| arg == "--help" || arg == "-h") {
        let args = std::iter::once("route".into())
            .chain(args)
            .map(|arg| arg.into_string().map_err(|_| "Invalid argument"))
            .collect::<Result<Vec<_>, _>>()?;
        return crate::config_cli::command(args).await;
    }
    let cmd = parse(args.into_iter())?;
    // Without a server there is nothing to ask, and `ensure` says why there is none.
    if cfg!(unix) {
        crate::service::command("ensure").await?;
    }
    let mut value = ask(
        &cmd.path(),
        "Route diagnostics",
        "Route diagnostics unavailable: daemon is not reachable.",
    )
    .await?;
    // Keep connection-wide readings separate from the daemon's per-model decision.
    // Join on the original names before hiding key-like legacy IDs.
    if let Some(candidates) = value["candidates"]
        .as_array()
        .filter(|rows| !rows.is_empty())
    {
        let usage = quota_identity::cached().await.ok();
        let mut connections = usage
            .and_then(|mut data| data.get_mut("connections").map(Value::take))
            .unwrap_or_default();
        if let Some(rows) = connections.as_array_mut() {
            rows.retain(|row| {
                candidates
                    .iter()
                    .any(|c| c["connection"] == row["connection"])
            });
        }
        value["connections"] = connections;
    }
    redact_targets(&mut value);
    if cmd.json {
        say(value);
    } else if cmd.alias.is_some() {
        explain(&value)?;
    } else {
        say(serde_json::to_string_pretty(&value)?);
    }
    Ok(())
}

/// Get a diagnostic from the running server.
pub(crate) async fn ask(path: &str, what: &str, offline: &str) -> Result<Value, Box<dyn Error>> {
    let address = crate::address("PROXY_ADDR", "127.0.0.1:8788")?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|_| "Could not initialize diagnostics client.")?;
    let response = client
        .get(format!("http://{address}{path}"))
        .send()
        .await
        .map_err(|_| offline)?;
    let status = response.status();
    let value = response.json::<Value>().await;
    if status == reqwest::StatusCode::NOT_FOUND {
        return Err("The running server is older than this command. Run rproxy restart.".into());
    }
    if !status.is_success() {
        let detail = value.ok().and_then(|v| {
            let message = v.pointer("/error/message")?.as_str()?;
            Some(format!(" {message}"))
        });
        let detail = detail.unwrap_or_default();
        return Err(format!("{what} failed (HTTP {}).{detail}", status.as_u16()).into());
    }
    value.map_err(|_| format!("{what} failed: invalid response.").into())
}

/// Print a decision for people.
fn explain(value: &Value) -> Result<(), Box<dyn Error>> {
    let text = |value: &Value| value.as_str().unwrap_or("unknown").to_owned();
    let target = |row: &Value| {
        let name = format!("{}/{}", text(&row["connection"]), text(&row["model"]));
        match row["effort"].as_str() {
            Some(effort) => format!("{name} (effort {effort})"),
            None => name,
        }
    };
    let name = text(&value["alias"]);
    if value["decision"] == "unavailable" {
        return Err(format!(
            "There is no route {}, or the settings are invalid.",
            crate::settings_shape::shown(&name)
        )
        .into());
    }
    say(format!("Route {name}, mode {}", text(&value["mode"])));
    say(match &value["decision"] {
        Value::Null => "Next session: no target can be used".into(),
        decision => format!("Next session: {}", target(decision)),
    });
    let rows = value["candidates"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    for (i, row) in rows.iter().enumerate() {
        let mut line = format!(
            "  {}. {}: {} ({})",
            i + 1,
            target(row),
            text(&row["classification"]),
            text(&row["reason"])
        );
        line += match row["quota_freshness"].as_str() {
            Some("fresh") => "",
            Some("stale") => ", usage stale",
            _ => ", usage unknown",
        };
        let limits = row["limiting_buckets"].as_array().into_iter().flatten();
        let limits: Vec<_> = limits.map(text).collect();
        if !limits.is_empty() {
            line += &format!(", limited by {}", limits.join(", "));
        }
        if let Some(note) = row["usage"].as_str() {
            line += &format!(". {note}");
        }
        say(line);
    }
    if !rows.is_empty() {
        if value["connections"]
            .as_array()
            .is_some_and(|c| !c.is_empty())
        {
            say("Cached usage by connection");
            quota_identity::table(value);
        } else {
            say("Connection usage unknown. Run rproxy quota to check the server.");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> impl Iterator<Item = OsString> {
        values
            .iter()
            .map(OsString::from)
            .collect::<Vec<_>>()
            .into_iter()
    }

    #[test]
    fn explain_accepts_mode_and_json_and_encodes_query() {
        let cmd = parse(args(&[
            "explain",
            "model/a & b",
            "--mode",
            "saving",
            "--protocol",
            "messages",
            "--tools",
            "--json",
        ]))
        .unwrap();
        assert_eq!(
            cmd.path(),
            "/internal/routes/explain?alias=model%2Fa+%26+b&mode=saving&protocol=messages&tools=true"
        );
        assert!(cmd.json);
    }

    #[test]
    fn rejects_missing_duplicate_and_unknown_arguments() {
        for input in [
            vec![],
            vec!["explain"],
            vec!["sessions", "extra"],
            vec!["sessions", "--mode", "saving"],
            vec!["explain", "x", "--mode"],
            vec!["explain", "x", "--protocol", "unknown"],
            vec!["explain", "x", "--tools", "--tools"],
            vec!["sessions", "--tools"],
            vec!["explain", "x", "--json", "--json"],
            vec!["explain", "--json"],
        ] {
            assert!(parse(args(&input)).is_err(), "{input:?}");
        }
    }
}
