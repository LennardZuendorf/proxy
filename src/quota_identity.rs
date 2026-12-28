//! One read-only usage check of a connection, and fixture-scoped proof that quota and
//! inference share one credential context.
use crate::{
    hosted::{HostedConnection, HostedProvider, Protocol},
    settings::{Connection, ConnectionProvider, RouteConfig, Settings, is_gpt},
    settings_shape::shown,
};
use serde_json::{Value, json};
use std::{
    env,
    error::Error,
    time::{Duration, SystemTime},
};

fn output(
    connection: &str,
    status: &str,
    evidence: &str,
    reason: &str,
    windows: &[String],
    transports: Value,
) {
    crate::say(
        json!({"connection":shown(connection),"adapter_version":env!("CARGO_PKG_VERSION"),"status":status,"evidence":evidence,"reason":reason,"windows":windows,"transports":transports}),
    );
}
async fn inference(connection: &HostedConnection, protocol: Protocol, model: &str) -> bool {
    let body = match protocol {
        Protocol::Responses => {
            json!({"model":model,"store":false,"max_output_tokens":8,"input":"Reply OK."})
        }
        Protocol::Messages => {
            json!({"model":model,"max_tokens":8,"messages":[{"role":"user","content":"Reply OK."}]})
        }
    };
    let Ok(Ok(mut response)) = tokio::time::timeout(
        Duration::from_secs(15),
        connection.inference(protocol, body, Some("fixture-session"), &Default::default()),
    )
    .await
    else {
        return false;
    };
    if response.content_length().is_some_and(|n| n > 1024 * 1024) {
        return false;
    }
    let Ok(Some(bytes)) = tokio::time::timeout(Duration::from_secs(15), async {
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if bytes.len().saturating_add(chunk.len()) > 1024 * 1024 {
                return None;
            }
            bytes.extend_from_slice(&chunk);
        }
        Some(bytes)
    })
    .await
    else {
        return false;
    };
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return false;
    };
    if value
        .get("id")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty)
    {
        return false;
    }
    match protocol {
        Protocol::Responses => {
            value.get("status").and_then(Value::as_str) == Some("completed")
                && value
                    .get("output")
                    .and_then(Value::as_array)
                    .is_some_and(|items| {
                        items.iter().any(|item| {
                            item.get("content")
                                .and_then(Value::as_array)
                                .is_some_and(|content| {
                                    content.iter().any(|part| {
                                        part.get("type").and_then(Value::as_str)
                                            == Some("output_text")
                                            && part
                                                .get("text")
                                                .and_then(Value::as_str)
                                                .is_some_and(|s| !s.is_empty())
                                    })
                                })
                        })
                    })
        }
        Protocol::Messages => {
            value.get("type").and_then(Value::as_str) == Some("message")
                && value
                    .get("stop_reason")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
                && value
                    .get("content")
                    .and_then(Value::as_array)
                    .is_some_and(|parts| {
                        parts.iter().any(|part| {
                            part.get("type").and_then(Value::as_str) == Some("text")
                                && part
                                    .get("text")
                                    .and_then(Value::as_str)
                                    .is_some_and(|s| !s.is_empty())
                        })
                    })
        }
    }
}
const UNPROVEN: &str = "Inference scope has not been proven.";

/// The windows of the profiles that serve a Meridian connection, or why there are none.
async fn meridian_windows(
    settings: &Settings,
    name: &str,
    connection: &Connection,
) -> Result<Result<Vec<String>, &'static str>, Box<dyn Error>> {
    let addr = crate::address("MERIDIAN_ADDR", crate::MERIDIAN_ADDR)?;
    let key = crate::meridian_key()?;
    let client = crate::http_client();
    if crate::meridian::gone(addr).await && crate::meridian::executable().is_some() {
        // The server starts and keeps it. A stopped server leaves the read to fail.
        crate::meridian::start_through_server().await;
    }
    let profiles = match crate::meridian::usage(&client, addr, key.as_ref()).await {
        Ok(profiles) => profiles,
        Err(reason) => return Ok(Err(reason)),
    };
    // Which kinds of profile the routes use, or both if no route uses the connection.
    let used: Vec<bool> = settings
        .routes
        .values()
        .flat_map(RouteConfig::all_targets)
        .filter(|target| target.connection == name)
        .map(|target| is_gpt(&target.model))
        .collect();
    let mut windows: Vec<String> = vec![];
    for chatgpt in [false, true] {
        let candidates: Vec<_> = profiles
            .iter()
            .filter(|p| p.chatgpt == chatgpt)
            .filter(|p| match &connection.profile {
                Some(profile) => p.id == *profile,
                None => used.is_empty() || used.contains(&chatgpt),
            })
            .collect();
        if candidates.len() > 1 {
            return Ok(Err(
                "Meridian has several profiles. Set a profile on the connection.",
            ));
        }
        if let Some(problem) = candidates.iter().find_map(|p| p.problem) {
            return Ok(Err(problem));
        }
        for bucket in candidates.iter().flat_map(|p| &p.observation.buckets) {
            if !windows.contains(&bucket.id) {
                windows.push(bucket.id.clone());
            }
        }
    }
    Ok(if windows.is_empty() {
        Err("Meridian reports no current usage for this connection.")
    } else {
        Ok(windows)
    })
}
const USAGE: &str = "Usage: rproxy quota [--json]
       rproxy quota verify CONNECTION [--inference] --json

Without verify, show the usage that the running server last read for each connection. quota verify
makes one read-only check itself. For a Meridian connection it has the server start Meridian
if nothing listens. Other checks need no running server.";

/// The usage that the running server has cached.
pub(crate) async fn cached() -> Result<Value, Box<dyn Error>> {
    crate::route_cli::ask(
        "/internal/quota",
        "Reading usage",
        "No running server, so there is no usage to show. Run rproxy start, or check one connection with rproxy quota verify CONNECTION --json.",
    )
    .await
}

async fn show(as_json: bool) -> Result<(), Box<dyn Error>> {
    let mut value = cached().await?;
    crate::settings_shape::redact_targets(&mut value);
    if as_json {
        crate::say(value);
    } else {
        table(&value);
    }
    Ok(())
}

pub(crate) fn table(value: &Value) {
    let text = |value: &Value| {
        let text = value.as_str().unwrap_or("unknown");
        text.escape_default().to_string()
    };
    let header = [
        "CONNECTION",
        "PROVIDER",
        "WINDOW",
        "REMAINING",
        "RESETS",
        "AGE",
        "STATE",
    ];
    let mut rows = vec![header.map(String::from)];
    let mut notes = vec![];
    for row in value["connections"].as_array().into_iter().flatten() {
        let (name, provider) = (text(&row["connection"]), text(&row["provider"]));
        let mut state = text(&row["state"]);
        let exhausted = state == "exhausted";
        if let Some(reason) = row["reason"].as_str().filter(|_| !exhausted) {
            state += &format!(" ({reason})");
        }
        if let Some(note) = row["usage"].as_str() {
            notes.push(format!("{name}: {note}"));
        }
        let windows = row["windows"].as_array().map_or(&[][..], Vec::as_slice);
        // What is wrong with the connection as a whole gets a line of its own.
        if windows.is_empty() || row["state"] == "unknown" || exhausted {
            let [window, age] = ["—"; 2].map(String::from);
            let (remaining, reset) = if exhausted {
                ("none", row["resets_at"].as_str().unwrap_or("unknown"))
            } else {
                ("unknown", "—")
            };
            rows.push([
                name.clone(),
                provider.clone(),
                window,
                remaining.into(),
                reset.into(),
                age,
                state.clone(),
            ]);
        }
        for window in windows {
            let mut id = text(&window["id"]);
            if let Some(serves) = window["serves"].as_str() {
                id = format!("{serves} {id}");
            }
            rows.push([
                name.clone(),
                provider.clone(),
                id,
                window["remaining_percent"]
                    .as_f64()
                    .map_or("unknown".into(), percent),
                window["resets_at"]
                    .as_str()
                    .map_or("—".into(), String::from),
                window["age_seconds"]
                    .as_u64()
                    .map_or("unknown".into(), |age| format!("{age}s")),
                if row["state"] == "stale" && window["state"] == "stale" {
                    state.clone()
                } else {
                    text(&window["state"])
                },
            ]);
        }
    }
    crate::config_cli::table(&rows);
    notes.iter().for_each(crate::say);
}

/// One decimal at most. What is left of nearly nothing does not look like nothing.
fn percent(value: f64) -> String {
    if value > 0.0 && value < 0.1 {
        return "<0.1%".into();
    }
    format!("{}%", (value * 10.0).round() / 10.0)
}

pub(crate) async fn command(args: Vec<String>) -> Result<(), Box<dyn Error>> {
    match args.as_slice() {
        [] => return show(false).await,
        [flag] if flag == "--json" => return show(true).await,
        _ if args.iter().any(|arg| arg == "--help" || arg == "-h") => {
            crate::say(USAGE);
            return Ok(());
        }
        _ => {}
    }
    if args.len() < 3
        || args[0] != "verify"
        || !args[2..].iter().any(|a| a == "--json")
        || args[2..]
            .iter()
            .any(|a| a != "--json" && a != "--inference")
        || args[2..].iter().filter(|a| *a == "--json").count() != 1
        || args[2..].iter().filter(|a| *a == "--inference").count() > 1
    {
        return Err(USAGE.into());
    }
    let name = args[1].as_str();
    let settings = crate::settings::load()?;
    let configured = settings.connections.get(name);
    let provider = configured
        .map(|connection| connection.provider)
        .or(match name {
            "ollama-cloud" => Some(ConnectionProvider::Ollama),
            "opencode-go" => Some(ConnectionProvider::OpencodeGo),
            "openrouter" => Some(ConnectionProvider::Openrouter),
            "meridian" => Some(ConnectionProvider::Meridian),
            "chatgpt" => Some(ConnectionProvider::Chatgpt),
            _ => None,
        });
    if provider.is_none() && shown(name) != name {
        return Err("Unknown connection. See rproxy connection list.".into());
    }
    let unread = |reason| {
        output(name, "unavailable", "none", reason, &[], json!({}));
        Ok(())
    };
    let Some(provider) = provider else {
        return unread("Connection is not configured.");
    };
    let connection = configured
        .cloned()
        .unwrap_or_else(|| Connection::new(provider));
    let (provider, model_var) = match provider {
        ConnectionProvider::Ollama => (HostedProvider::Ollama, "OLLAMA_QUOTA_PROBE_MODEL"),
        ConnectionProvider::OpencodeGo => (HostedProvider::Go, "OPENCODE_GO_QUOTA_PROBE_MODEL"),
        ConnectionProvider::Openrouter => {
            (HostedProvider::Openrouter, "OPENROUTER_QUOTA_PROBE_MODEL")
        }
        ConnectionProvider::Meridian => {
            return match meridian_windows(&settings, name, &connection).await? {
                Ok(windows) => {
                    output(
                        name,
                        "unavailable",
                        "quota_only",
                        UNPROVEN,
                        &windows,
                        json!({}),
                    );
                    Ok(())
                }
                Err(reason) => unread(reason),
            };
        }
        ConnectionProvider::Chatgpt => {
            return unread(
                "The ChatGPT login does not report usage. Use a ChatGPT profile in Meridian to read it.",
            );
        }
    };
    let key_var = connection.key_env().unwrap_or("");
    let monthly_budget = connection.monthly_budget_usd;
    let key = env::var(key_var).unwrap_or_default();
    let fixture = env::var("RPROXY_QUOTA_TEST_BASE_URL").ok();
    let connection = match HostedConnection::new(provider, &key, fixture.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            output(name, "unavailable", "none", e, &[], json!({}));
            return Ok(());
        }
    };
    let usage = connection.read_usage().await.ok();
    let usage =
        usage.map(|value| connection.normalize_usage(&value, monthly_budget, SystemTime::now()));
    let observation = match usage {
        Some(Ok(o)) => o,
        Some(Err(crate::openrouter::NO_BUDGET)) => {
            return unread(
                "The key has no limit and the connection has no monthly_budget_usd, so usage is unknown.",
            );
        }
        _ => {
            output(
                name,
                "unavailable",
                "none",
                "Quota request failed or response is unsupported.",
                &[],
                json!({}),
            );
            return Ok(());
        }
    };
    let windows: Vec<String> = observation.buckets.into_iter().map(|b| b.id).collect();
    if !args.iter().any(|a| a == "--inference") {
        output(
            name,
            "unavailable",
            "quota_only",
            UNPROVEN,
            &windows,
            json!({}),
        );
        return Ok(());
    }
    if fixture.is_none() {
        output(
            name,
            "unavailable",
            "quota_only",
            "Live inference is blocked because billing safety is unproven.",
            &windows,
            json!({}),
        );
        return Ok(());
    }
    let model = env::var(model_var).unwrap_or_default();
    let responses = inference(&connection, Protocol::Responses, &model).await;
    let messages = inference(&connection, Protocol::Messages, &model).await;
    let transports = json!({"responses": if responses {"same_credential"} else {"unavailable"}, "messages": if messages {"same_credential"} else {"unavailable"}});
    if responses && messages {
        output(
            name,
            "verified",
            "fixture_same_credential",
            "Synthetic fixture quota and inference used the same immutable credential context.",
            &windows,
            transports,
        );
    } else {
        output(
            name,
            "unavailable",
            "quota_only",
            "One or more fixture inference transports could not be proven.",
            &windows,
            transports,
        );
    }
    Ok(())
}
