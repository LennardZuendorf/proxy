use std::{error::Error, ffi::OsString, time::Duration};

use rig_reqwest::reqwest::{self, Url};

const USAGE: &str = "Usage: rproxy route explain ALIAS [--mode MODE] [--protocol messages|responses] [--tools] [--json] | rproxy route sessions [--json]";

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
    let cmd = parse(args)?;
    let address = crate::address("PROXY_ADDR", "127.0.0.1:8788")?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|_| "Could not initialize diagnostics client.")?;
    let response = client
        .get(format!("http://{address}{}", cmd.path()))
        .send()
        .await
        .map_err(|_| "Route diagnostics unavailable: daemon is not reachable.")?;
    if !response.status().is_success() {
        return Err(format!(
            "Route diagnostics failed (HTTP {}).",
            response.status().as_u16()
        )
        .into());
    }
    let value: serde_json::Value = response
        .json()
        .await
        .map_err(|_| "Invalid route diagnostics response.")?;
    if cmd.json {
        println!("{}", serde_json::to_string(&value)?);
    } else {
        println!("{}", serde_json::to_string_pretty(&value)?);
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
