//! Fixture-scoped proof that quota and inference share one credential context.
use crate::hosted::{HostedConnection, HostedProvider, Protocol};
use serde_json::{Value, json};
use std::{env, error::Error, time::Duration};

fn output(
    connection: &str,
    status: &str,
    evidence: &str,
    reason: &str,
    windows: &[String],
    transports: Value,
) {
    println!(
        "{}",
        json!({"connection":connection,"adapter_version":env!("CARGO_PKG_VERSION"),"status":status,"evidence":evidence,"reason":reason,"windows":windows,"transports":transports})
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
        connection.inference(protocol, body, Some("fixture-session")),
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
pub(crate) async fn command(args: Vec<String>) -> Result<(), Box<dyn Error>> {
    if args.len() < 3
        || args[0] != "verify"
        || !args[2..].iter().any(|a| a == "--json")
        || args[2..]
            .iter()
            .any(|a| a != "--json" && a != "--inference")
        || args[2..].iter().filter(|a| *a == "--json").count() != 1
        || args[2..].iter().filter(|a| *a == "--inference").count() > 1
    {
        return Err("Usage: rproxy quota verify CONNECTION [--inference] --json".into());
    }
    let name = args[1].as_str();
    let settings = crate::settings::load()?;
    let configured = settings.connections.get(name);
    let (provider, key_var, model_var) = if let Some(connection) = configured {
        let provider = match connection.provider {
            crate::settings::ConnectionProvider::Ollama => HostedProvider::Ollama,
            crate::settings::ConnectionProvider::OpencodeGo => HostedProvider::Go,
            _ => {
                output(
                    name,
                    "unavailable",
                    "none",
                    "Account identity proof is not implemented.",
                    &[],
                    json!({}),
                );
                return Ok(());
            }
        };
        let model_var = match provider {
            HostedProvider::Ollama => "OLLAMA_QUOTA_PROBE_MODEL",
            HostedProvider::Go => "OPENCODE_GO_QUOTA_PROBE_MODEL",
        };
        (provider, connection.key_env().unwrap_or(""), model_var)
    } else {
        match name {
            "ollama-cloud" => (
                HostedProvider::Ollama,
                "OLLAMA_API_KEY",
                "OLLAMA_QUOTA_PROBE_MODEL",
            ),
            "opencode-go" => (
                HostedProvider::Go,
                "OPENCODE_API_KEY",
                "OPENCODE_GO_QUOTA_PROBE_MODEL",
            ),
            "meridian" | "chatgpt" => {
                output(
                    name,
                    "unavailable",
                    "none",
                    "Account identity proof is not implemented.",
                    &[],
                    json!({}),
                );
                return Ok(());
            }
            _ => {
                output(
                    name,
                    "unavailable",
                    "none",
                    "Connection is not configured.",
                    &[],
                    json!({}),
                );
                return Ok(());
            }
        }
    };
    let key = env::var(key_var).unwrap_or_default();
    let fixture = env::var("RPROXY_QUOTA_TEST_BASE_URL").ok();
    let connection = match HostedConnection::new(provider, &key, fixture.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            output(name, "unavailable", "none", e, &[], json!({}));
            return Ok(());
        }
    };
    let observation = match connection.quota().await {
        Ok(o) => o,
        Err(_) => {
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
            "Inference scope has not been proven.",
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
