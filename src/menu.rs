use axum::http::HeaderValue;
use hyper_util::rt::TokioExecutor;
use rig_core::catalog::Catalog;
use rig_reqwest::reqwest;
use serde_json::{Value, json};
use std::{
    error::Error,
    hash::{BuildHasher, RandomState},
    io::{self, IsTerminal, Write},
    time::Duration,
};

use crate::{
    HttpClient, address, connect, meridian, migrate, service,
    settings::{self, Provider, Settings, Snapshot, Target},
};
type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub(crate) fn prompt(label: &str) -> io::Result<String> {
    print!("{label} ");
    io::stdout().flush()?;
    let mut input = String::new();
    if io::stdin().read_line(&mut input)? == 0 {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Input closed"));
    }
    Ok(input.trim().to_owned())
}

fn choose_alias(settings: &Settings) -> Result<String> {
    for (i, name) in settings.routes.keys().enumerate() {
        println!("  {}. {}", i + 1, name);
    }
    let input = prompt("Alias (number or name):")?;
    if settings.routes.contains_key(&input) {
        return Ok(input);
    }
    let index = input.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
    index
        .and_then(|i| settings.routes.keys().nth(i))
        .cloned()
        .ok_or_else(|| "Unknown alias".into())
}

async fn models(provider: Provider) -> Result<Vec<String>> {
    match provider {
        Provider::Meridian => {
            let client: HttpClient =
                hyper_util::client::legacy::Client::builder(TokioExecutor::new()).build_http();
            let addr = address("MERIDIAN_ADDR", "127.0.0.1:3456")?;
            let key = std::env::var("MERIDIAN_API_KEY")
                .ok()
                .map(|s| HeaderValue::from_str(&s))
                .transpose()?;
            let mut list = meridian::catalog_starting(&client, addr, key.as_ref()).await?;
            list.retain(|id| {
                id.starts_with("claude-")
                    || ["opus", "fable", "haiku", "sonnet"].contains(&id.as_str())
            });
            list.insert(0, "auto".into());
            Ok(list)
        }
        Provider::Chatgpt => Ok(Catalog::builtin()
            .iter()
            .filter(|m| m.provider.vendor() == "chatgpt")
            .map(|m| m.id.clone())
            .collect()),
    }
}

async fn target(role: &str, old: Option<&Target>) -> Result<Target> {
    println!("{role} provider:  1 Meridian   2 ChatGPT");
    let provider = match prompt("Provider (Enter keeps current):")?
        .to_lowercase()
        .as_str()
    {
        "1" | "meridian" => Provider::Meridian,
        "2" | "chatgpt" => Provider::Chatgpt,
        "" if old.is_some() => old.unwrap().provider,
        _ => return Err("Choose Meridian or ChatGPT".into()),
    };
    let list = match models(provider).await {
        Ok(list) => list,
        Err(err) => {
            println!("Catalog unavailable ({err}). You can enter a model ID.");
            vec![]
        }
    };
    if provider == Provider::Chatgpt {
        println!("Rig model catalog. Test verifies access on your account.");
    }
    for (i, id) in list.iter().enumerate() {
        println!("  {}. {id}", i + 1);
    }
    let input = prompt("Model number or ID (Enter keeps current):")?;
    let model = if input.is_empty() {
        old.filter(|s| s.provider == provider)
            .map(|s| s.model.clone())
            .ok_or("Select a model")?
    } else if let Ok(index) = input.parse::<usize>() {
        index
            .checked_sub(1)
            .and_then(|i| list.get(i))
            .ok_or("Model number out of range")?
            .clone()
    } else {
        input
    };
    Ok(Target { provider, model })
}

async fn edit(mut snapshot: Snapshot, existing: bool) -> Result<()> {
    snapshot.check_writable()?;
    let name = if existing {
        choose_alias(&snapshot.settings)?
    } else {
        prompt("New alias name:")?
    };
    if !existing && snapshot.settings.routes.contains_key(&name) {
        return Err("Alias already exists. Choose Edit.".into());
    }
    let [primary, fallback] = snapshot.settings.pair(&name)?;
    let short = |old: &Option<_>| old.as_ref().and_then(|t| snapshot.settings.shorthand(t));
    let current = short(&primary);
    // A target with more than a provider and model can be kept or replaced.
    let keep = match &primary {
        Some(old) if current.is_none() => {
            match prompt(&format!("Primary {old}: [s]et, or Enter to keep:"))?
                .to_lowercase()
                .as_str()
            {
                "" => true,
                "s" | "set" => false,
                _ => return Err("Unknown primary action".into()),
            }
        }
        _ => false,
    };
    let primary = if keep {
        None
    } else {
        Some(Some(target("Primary", current.as_ref()).await?.into()))
    };
    let action = prompt("Fallback: [s]et, [n]one, or Enter to keep:")?;
    let fallback = match action.to_lowercase().as_str() {
        "" => None,
        "n" | "none" => Some(None),
        "s" | "set" => Some(Some(
            target("Fallback", short(&fallback).as_ref()).await?.into(),
        )),
        _ => return Err("Unknown fallback action".into()),
    };
    snapshot.settings.edit_pair(&name, [primary, fallback])?;
    snapshot.save()?;
    println!("Saved {name}. Connect updates its client entries.");
    Ok(())
}

/// A new ID for each call. The standard library seeds each hasher from the system.
fn random_id() -> String {
    let part = || RandomState::new().hash_one(std::time::SystemTime::now());
    format!("{:016x}{:016x}", part(), part())
}

pub async fn test(settings: &Settings, name: &str) -> Result<()> {
    let (name, route) = settings.resolve(name).ok_or("Unknown alias")?;
    if route.targets.is_empty() {
        return Err("Alias is unmapped. Run rproxy provider connect.".into());
    }
    let addr = address("PROXY_ADDR", "127.0.0.1:8788")?;
    let (path, body) = if settings.speaks_messages(name) {
        (
            "messages",
            json!({"model":name,"max_tokens":40,"stream":true,"messages":[{"role":"user","content":"Reply with only OK."}]}),
        )
    } else {
        (
            "responses",
            json!({"model":name,"input":"Reply with only OK.","stream":true,"store":false}),
        )
    };
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(90))
        .build()?;
    let mut reply = client
        .post(format!("http://{addr}/v1/{path}"))
        // OpenCode Go refuses a request without one. No session gets bound by this
        // header alone.
        .header("x-opencode-session", random_id())
        .json(&body)
        .send()
        .await?;
    let status = reply.status();
    if !status.is_success() {
        let detail = reply.json::<Value>().await.ok().and_then(|v| {
            v.pointer("/error/message")
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
        return Err(format!(
            "Test failed (HTTP {status}): {}",
            detail.as_deref().unwrap_or("gateway error")
        )
        .into());
    }
    let route = ["x-rproxy-provider", "x-rproxy-model", "x-rproxy-route"].map(|k| {
        reply
            .headers()
            .get(k)
            .and_then(|h| h.to_str().ok())
            .unwrap_or("unknown")
            .to_owned()
    });
    let mut raw = Vec::new();
    while let Some(chunk) = reply.chunk().await? {
        if raw.len() + chunk.len() > 1024 * 1024 {
            return Err("Test reply exceeded 1 MiB".into());
        }
        raw.extend_from_slice(&chunk);
    }
    let mut complete = false;
    let mut text = String::new();
    for line in std::str::from_utf8(&raw)?
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
    {
        let Ok(ev) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        match ev["type"].as_str() {
            Some("response.completed" | "message_stop") => complete = true,
            Some("response.failed" | "response.incomplete" | "error") => {
                return Err("Provider ended the test with a stream error".into());
            }
            Some("response.output_text.delta") => {
                text.push_str(ev["delta"].as_str().unwrap_or_default())
            }
            Some("content_block_delta") => text.push_str(
                ev.pointer("/delta/text")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            ),
            _ => {}
        }
    }
    if !complete || text.trim().is_empty() {
        return Err("No completed text reply from the provider".into());
    }
    println!(
        "{name} → {}/{} ({})   {}",
        route[0],
        route[1],
        route[2],
        text.trim().escape_default()
    );
    Ok(())
}

pub async fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(2).collect();
    if let [action, rest @ ..] = args.as_slice()
        && action == "migrate"
    {
        return migrate::command(rest).await;
    }
    if args.first().is_some_and(|action| action == "validate") {
        let args = std::iter::once("settings".into()).chain(args).collect();
        return crate::config_cli::command(args).await;
    }
    let path = settings::path()?;
    let initial = Snapshot::read(path.clone())?;
    if !args.is_empty() {
        let mut snapshot = initial;
        return match args.as_slice() {
            [action] if action == "list" => {
                crate::alias_cli::table(&snapshot.settings);
                Ok(())
            }
            [action, name] if action == "test" => test(&snapshot.settings, name).await,
            [action, name, primary, rest @ ..] if action == "set" && rest.len() <= 1 => {
                snapshot.check_writable()?;
                let primary = snapshot.settings.parse_target(primary)?;
                let fallback = rest.first().map(|s| snapshot.settings.parse_target(s)).transpose()?;
                snapshot.settings.edit_pair(name, [Some(Some(primary)), Some(fallback)])?;
                snapshot.save()?;
                println!("Saved {name}.");
                Ok(())
            }
            _ => Err("Usage: rproxy settings [list | test ALIAS | set ALIAS PROVIDER/MODEL [FALLBACK_PROVIDER/MODEL] | validate [FILE] | migrate [--to 2] [--dry-run] [--yes]]".into()),
        };
    }
    loop {
        let snapshot = Snapshot::read(path.clone())?;
        if io::stdout().is_terminal() {
            print!("\x1b[1m");
        }
        print!("\nrproxy settings");
        if io::stdout().is_terminal() {
            print!("\x1b[0m");
        }
        println!("   {}\n", path.display());
        crate::alias_cli::table(&snapshot.settings);
        println!(
            "\n[a] Add   [e] Edit   [t] Test   [c] Connect   [v] Provider setup   [i] Routing policies   [p] Proxy controls   [q] Quit"
        );
        let choice = match prompt(">") {
            Ok(s) => s,
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        let result = match choice.to_lowercase().as_str() {
            "a" | "add" => edit(snapshot, false).await,
            "e" | "edit" => edit(snapshot, true).await,
            "t" | "test" => match choose_alias(&snapshot.settings) {
                Ok(name) => test(&snapshot.settings, &name).await,
                Err(e) => Err(e),
            },
            "c" | "connect" => connect::interactive(&snapshot.settings),
            "v" | "provider" => {
                let providers = crate::provider_setup::discover(None).await?;
                crate::provider_setup::wizard(snapshot, &providers)
            }
            "i" | "policy" => crate::policy_setup::wizard(false).await,
            "p" | "proxy" => {
                let action = prompt("Proxy action (start, status, stop, restart):")?;
                match action.as_str() {
                    "start" | "status" | "stop" | "restart" => service::command(&action).await,
                    _ => Err("Unknown proxy action".into()),
                }
            }
            "q" | "quit" => return Ok(()),
            "" => continue,
            _ => Err("Choose one of the displayed actions".into()),
        };
        if let Err(e) = result {
            eprintln!("Error: {e}");
        }
    }
}
