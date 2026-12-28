//! Preview and merge the rproxy provider into the client's active configuration.
use crate::settings::Settings;
use jsonc_parser::{
    ParseOptions,
    cst::{CstInputValue, CstObject, CstRootNode},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    env,
    error::Error,
    fs,
    io::{self, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    str::FromStr,
};
use yaml_edit::{Mapping, YamlFile};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Client {
    Omp,
    OpenCode,
    Claude,
}

fn env_dir(key: &str) -> Option<PathBuf> {
    env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

impl Client {
    pub(crate) fn path(self) -> Result<PathBuf> {
        let home = env_dir("HOME").ok_or("HOME is unset")?;
        let (dir, choices): (_, &[&str]) = match self {
            Self::Omp => {
                let root = env_dir("PI_CONFIG_DIR").unwrap_or_else(|| ".omp".into());
                (
                    env_dir("PI_CODING_AGENT_DIR").unwrap_or_else(|| home.join(root).join("agent")),
                    &["models.yml", "models.yaml", "models.json"],
                )
            }
            Self::OpenCode => {
                if let Some(path) = env_dir("OPENCODE_CONFIG") {
                    return Ok(path);
                }
                (
                    env_dir("OPENCODE_CONFIG_DIR").unwrap_or_else(|| {
                        env_dir("XDG_CONFIG_HOME")
                            .unwrap_or_else(|| home.join(".config"))
                            .join("opencode")
                    }),
                    &["opencode.jsonc", "opencode.json"],
                )
            }
            Self::Claude => (
                env_dir("CLAUDE_CONFIG_DIR").unwrap_or_else(|| home.join(".claude")),
                &["settings.json"],
            ),
        };
        Ok(choices
            .iter()
            .map(|name| dir.join(name))
            .find(|p| p.exists())
            .unwrap_or_else(|| dir.join(choices[0])))
    }
}

/// The command a client runs to have the server up before it sends anything.
pub(crate) fn ensure_command(addr: SocketAddr) -> Result<String> {
    let executable = stable_executable(env::current_exe()?)?;
    let executable = executable
        .to_str()
        .filter(|path| !path.chars().any(char::is_control))
        .ok_or("The rproxy path cannot be written into a client command")?;
    let quoted = |text: &str| text.replace('\'', r"'\''");
    // The server belongs to a config folder, which the client may not be started with.
    let config = env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|path| PathBuf::from(path).is_absolute() && !path.chars().any(char::is_control))
        .map(|path| format!(" XDG_CONFIG_HOME='{}'", quoted(&path)))
        .unwrap_or_default();
    Ok(format!(
        "PROXY_ADDR='{addr}'{config} '{}' ensure",
        quoted(executable)
    ))
}

/// Prefer the name on PATH: package managers keep it across upgrades, while the
/// file behind it moves.
pub(crate) fn stable_executable(current: PathBuf) -> io::Result<PathBuf> {
    let real = fs::canonicalize(&current)?;
    Ok(env::var_os("PATH")
        .and_then(|path| {
            env::split_paths(&path)
                .map(|directory| directory.join("rproxy"))
                .find(|found| {
                    found.is_absolute() && fs::canonicalize(found).is_ok_and(|file| file == real)
                })
        })
        .unwrap_or(real))
}

fn prompt(label: &str) -> Result<String> {
    print!("{label} ");
    io::stdout().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    Ok(line.trim().to_owned())
}

pub fn interactive(settings: &Settings) -> Result<()> {
    let client = match prompt("Connect [1] OMP  [2] OpenCode  [3] Claude Code  [Enter] Back:")?
        .to_lowercase()
        .as_str()
    {
        "1" | "omp" => Client::Omp,
        "2" | "opencode" => Client::OpenCode,
        "3" | "claude" | "claude code" => Client::Claude,
        "" => return Ok(()),
        _ => return Err("Unknown client".into()),
    };
    let addr = crate::address("PROXY_ADDR", "127.0.0.1:8788")?;
    let change = Change::prepare(client, client.path()?, settings, addr)?;
    println!("{}", change.preview);
    if change.before.as_deref() == Some(&change.after) {
        println!("Already connected.");
    } else if matches!(
        prompt("Apply this change? [y/N]")?.to_lowercase().as_str(),
        "y" | "yes"
    ) {
        change.apply()?;
        println!("Saved. Restart the client to load its configuration.");
    }
    Ok(())
}

struct Change {
    path: PathBuf,
    before: Option<String>,
    after: String,
    preview: String,
}

fn read(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

impl Change {
    fn prepare(
        client: Client,
        path: PathBuf,
        settings: &Settings,
        addr: SocketAddr,
    ) -> Result<Self> {
        // Follow existing configuration symlinks, including dotfile-manager links.
        let path = match fs::symlink_metadata(&path) {
            Ok(_) => fs::canonicalize(path)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => path,
            Err(e) => return Err(e.into()),
        };
        let before = read(&path)?;
        let url = format!("http://{addr}");
        let mut preview = format!("File: {}\n", path.display());
        let yaml = client == Client::Omp && path.extension().is_none_or(|e| e != "json");
        let old = existing(before.as_deref().unwrap_or(""), yaml)?;
        let mut proposed = BTreeSet::new();
        let patch = match client {
            Client::Omp | Client::OpenCode => {
                let mut models = Vec::new();
                let mut model_map = serde_json::Map::new();
                for entry in crate::alias_cli::catalog(settings) {
                    let id = entry.id;
                    let protocol = entry.transport();
                    let messages = protocol == "anthropic-messages";
                    proposed.insert(id.to_owned());
                    preview += &format!("  rproxy/{id}  {protocol}\n");
                    if client == Client::Omp {
                        let mut model = json!({"id":id, "name":id, "api":protocol, "baseUrl":if messages {url.clone()} else {format!("{url}/v1")}});
                        if !messages {
                            model["compat"] = json!({"statefulResponses":false});
                        }
                        models.push(model);
                    } else {
                        let package = if messages {
                            "@opencode/ai/providers/anthropic-compatible"
                        } else {
                            "@opencode/ai/providers/openai-compatible/responses"
                        };
                        model_map.insert(
                            id.to_string(),
                            json!({"name":id,"package":package,"capabilities":{"tools":true}}),
                        );
                    }
                }
                let (gateway, next) = if client == Client::Omp {
                    (&old["providers"]["rproxy"]["baseUrl"], url.clone())
                } else {
                    (
                        &old["providers"]["rproxy"]["settings"]["baseURL"],
                        format!("{url}/v1"),
                    )
                };
                preview += &format!("  Provider gateway: {} -> {next}\n", prior_gateway(gateway));
                if client == Client::Omp {
                    json!({"providers":{"rproxy":{"baseUrl":url,"api":"anthropic-messages","apiKey":"local-placeholder","headers":{"x-meridian-agent":"pi"},"models":models}}})
                } else {
                    json!({"providers":{"rproxy":{"name":"rproxy","package":"@opencode/ai/providers/anthropic-compatible","settings":{"baseURL":format!("{url}/v1"),"apiKey":"local-placeholder"},"models":model_map}}})
                }
            }
            Client::Claude => {
                let mut options = vec![];
                for id in settings.mapped() {
                    if settings.speaks_messages(id) {
                        proposed.insert(id.to_owned());
                        options.push(json!({"model":id,"label":format!("rproxy/{id}")}));
                        preview += &format!("  rproxy/{id}  Messages\n");
                    } else {
                        preview += &format!("  Skip {id} (requires Responses)\n");
                    }
                }
                let default = options
                    .iter()
                    .find(|r| r["model"] == old["model"])
                    .or_else(|| options.iter().find(|r| r["model"] == "genius"))
                    .or(options.first())
                    .ok_or("No Messages-compatible routes available for Claude Code")?["model"]
                    .clone();
                preview += &format!(
                    "  User-wide gateway: {} -> {url}\n",
                    prior_gateway(&old["env"]["ANTHROPIC_BASE_URL"])
                );
                preview += &format!(
                    "  Default model: {} -> {default}\n",
                    prior_model(&old["model"])
                );
                for family in ["OPUS", "SONNET", "HAIKU", "FABLE"] {
                    let k = format!("ANTHROPIC_DEFAULT_{family}_MODEL");
                    preview += &format!("  {k}: {} -> {default}\n", prior_model(&old["env"][&k]));
                }
                preview += if old["env"].get("ANTHROPIC_AUTH_TOKEN").is_some() {
                    "  Keep configured gateway token.\n"
                } else {
                    "  Add local placeholder gateway token.\n"
                };
                let mut patch = json!({"model":default,"env":{"ANTHROPIC_BASE_URL":url,"ANTHROPIC_AUTH_TOKEN":"local-placeholder","ANTHROPIC_DEFAULT_OPUS_MODEL":default,"ANTHROPIC_DEFAULT_SONNET_MODEL":default,"ANTHROPIC_DEFAULT_HAIKU_MODEL":default,"ANTHROPIC_DEFAULT_FABLE_MODEL":default},"modelPicker":{"options":options}});
                if cfg!(unix) {
                    // Exit 2 shows the reason and lets the session start. Nothing may
                    // reach stdout, which becomes the model's context.
                    let command = format!("{} >/dev/null || exit 2", ensure_command(addr)?);
                    preview += &format!("  SessionStart hook: {}\n", command);
                    patch["hooks"] =
                        json!({"SessionStart":[{"hooks":[{"type":"command","command":command}]}]});
                }
                patch
            }
        };
        let previous: BTreeSet<String> = match client {
            Client::Omp => old["providers"]["rproxy"]["models"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|m| m["id"].as_str().map(String::from))
                .collect(),
            Client::OpenCode => old["providers"]["rproxy"]["models"]
                .as_object()
                .into_iter()
                .flat_map(|m| m.keys().cloned())
                .collect(),
            Client::Claude => old["modelPicker"]["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|row| managed_picker(row))
                .filter_map(|row| row["model"].as_str().map(String::from))
                .collect(),
        };
        for (verb, ids) in [
            ("Add", proposed.difference(&previous).collect::<Vec<_>>()),
            ("Configure", proposed.intersection(&previous).collect()),
            ("Remove", previous.difference(&proposed).collect()),
        ] {
            for id in ids {
                preview += &format!("  {verb} rproxy/{}\n", id.escape_default());
            }
        }
        let text = before.as_deref().unwrap_or("");
        let after = if yaml {
            merge_yaml(text, &patch)?
        } else {
            merge_json(
                text,
                &patch,
                path.extension().is_some_and(|ext| ext == "json") && client != Client::OpenCode,
            )?
        };
        Ok(Self {
            path,
            before,
            after,
            preview,
        })
    }

    fn apply(self) -> Result<()> {
        crate::settings::replace_if_unchanged(
            &self.path,
            self.before.as_deref().map(str::as_bytes),
            self.after.as_bytes(),
        )?;
        Ok(())
    }
}

fn prior_gateway(value: &Value) -> &str {
    // An existing URL can have credentials in its path, query, or userinfo.
    if value.is_null() {
        "(unset)"
    } else {
        "(configured URL hidden)"
    }
}

fn prior_model(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| "(unset)".into(), |id| id.escape_default().to_string())
}

/// A hook group that holds only the command Connect writes.
fn managed_hook(group: &Value) -> bool {
    group["hooks"].as_array().is_some_and(|hooks| {
        !hooks.is_empty()
            && hooks.iter().all(|hook| {
                hook["command"].as_str().is_some_and(|command| {
                    command.starts_with("PROXY_ADDR=")
                        && command.contains("rproxy")
                        && command.ends_with("' ensure >/dev/null || exit 2")
                })
            })
    })
}

fn managed_picker(row: &Value) -> bool {
    row["label"]
        .as_str()
        .and_then(|label| label.strip_prefix("rproxy/"))
        .is_some_and(|id| Some(id) == row["model"].as_str())
}

fn existing(text: &str, yaml: bool) -> Result<Value> {
    if text.trim().is_empty() {
        return Ok(json!({}));
    }
    if !yaml {
        return jsonc_parser::parse_to_serde_value(text, &Default::default())
            .map_err(|_| "Invalid client JSON".into());
    }
    let file = YamlFile::from_str(text).map_err(|_| "Invalid OMP YAML")?;
    let provider = file
        .document()
        .and_then(|d| d.as_mapping())
        .and_then(|m| m.get_mapping("providers"))
        .and_then(|m| m.get_mapping("rproxy"));
    let Some(provider) = provider else {
        return Ok(json!({}));
    };
    let gateway = provider
        .get("baseUrl")
        .and_then(|node| node.as_scalar().map(|s| s.as_string()));
    let models: Vec<_> = provider
        .get_sequence("models")
        .into_iter()
        .flat_map(|s| s.values().collect::<Vec<_>>())
        .filter_map(|node| {
            node.as_mapping()?
                .get("id")?
                .as_scalar()
                .map(|s| json!({"id":s.as_string()}))
        })
        .collect();
    Ok(json!({"providers":{"rproxy":{"models":models,"baseUrl":gateway}}}))
}

fn cst_value(value: &Value) -> CstInputValue {
    match value {
        Value::Array(a) => CstInputValue::Array(a.iter().map(cst_value).collect()),
        Value::Object(o) => {
            CstInputValue::Object(o.iter().map(|(k, v)| (k.clone(), cst_value(v))).collect())
        }
        Value::Bool(v) => CstInputValue::Bool(*v),
        Value::String(v) => CstInputValue::String(v.clone()),
        Value::Null => CstInputValue::Null,
        Value::Number(v) => CstInputValue::Number(v.to_string()),
    }
}

fn merge_json(text: &str, patch: &Value, strict: bool) -> Result<String> {
    let text = if text.trim().is_empty() { "{}\n" } else { text };
    if strict {
        serde_json::from_str::<Value>(text).map_err(|_| "Invalid JSON in client configuration")?;
    }
    let opts = ParseOptions::default();
    let cst = CstRootNode::parse(text, &opts).map_err(|_| "Invalid client JSONC")?;
    let root = cst
        .object_value()
        .ok_or("Expected a JSON object in client config")?;
    json_fields(&root, patch)?;
    Ok(cst.to_string())
}

fn json_fields(obj: &CstObject, patch: &Value) -> Result<()> {
    for (key, value) in patch.as_object().expect("patch object") {
        if (key == "apiKey" || key == "ANTHROPIC_AUTH_TOKEN") && obj.get(key).is_some() {
            continue;
        }
        if key == "options" {
            let array = obj
                .array_value_or_create(key)
                .ok_or("Expected an array of Claude modelPicker options")?;
            let desired = value.as_array().unwrap();
            let mut retained = BTreeSet::new();
            for item in array.elements() {
                let old: Value =
                    jsonc_parser::parse_to_serde_value(&item.to_string(), &Default::default())
                        .map_err(|_| "Invalid picker option")?;
                if managed_picker(&old) {
                    let id = old["model"].as_str().unwrap();
                    if !desired.iter().any(|row| row["model"] == id)
                        || !retained.insert(id.to_owned())
                    {
                        item.remove();
                    }
                }
            }
            for row in desired {
                if !retained.contains(row["model"].as_str().unwrap()) {
                    array.append(cst_value(row));
                }
            }
        } else if key == "SessionStart" {
            let array = obj
                .array_value_or_create(key)
                .ok_or("Expected an array of Claude SessionStart hooks")?;
            let desired = &value[0];
            let mut present = false;
            for item in array.elements() {
                let old: Value =
                    jsonc_parser::parse_to_serde_value(&item.to_string(), &Default::default())
                        .map_err(|_| "Invalid SessionStart hook")?;
                if managed_hook(&old) {
                    if present || old != *desired {
                        item.remove();
                    } else {
                        present = true;
                    }
                }
            }
            if !present {
                array.append(cst_value(desired));
            }
        } else if value.is_object() && key != "models" {
            json_fields(
                &obj.object_value_or_create(key)
                    .ok_or_else(|| format!("Expected an object for client key {key}"))?,
                value,
            )?;
        } else if let Some(prop) = obj.get(key) {
            prop.set_value(cst_value(value));
        } else {
            obj.append(key, cst_value(value));
        }
    }
    Ok(())
}

fn merge_yaml(text: &str, patch: &Value) -> Result<String> {
    let text = if text.trim().is_empty() {
        "providers: {}\n"
    } else {
        text
    };
    let file = YamlFile::from_str(text).map_err(|_| "Invalid OMP YAML")?;
    if file.documents().count() != 1 {
        return Err("Expected one OMP YAML document".into());
    }
    let root = file
        .document()
        .and_then(|d| d.as_mapping())
        .ok_or("Expected an OMP YAML mapping")?;
    yaml_fields(&root, patch)?;
    Ok(file.to_string())
}

fn yaml_fields(map: &Mapping, patch: &Value) -> Result<()> {
    for (key, value) in patch.as_object().expect("patch object") {
        if key == "apiKey" && map.get(key.as_str()).is_some() {
            continue;
        }
        if value.is_object() {
            if map.get(key.as_str()).is_none() {
                map.set(key.as_str(), Mapping::new());
            }
            let child = map
                .get_mapping(key.as_str())
                .ok_or_else(|| format!("Expected a YAML mapping for {key}"))?;
            yaml_fields(&child, value)?;
        } else {
            // JSON-quoted strings and sequences are valid YAML, including arbitrary alias names.
            let nodes = YamlFile::from_str(&format!("value: {}\n", serde_json::to_string(value)?))
                .map_err(|_| "Invalid generated OMP entry")?;
            let node = nodes
                .document()
                .unwrap()
                .get("value")
                .ok_or("Empty OMP value")?;
            map.set(key.as_str(), node);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn prepare(client: Client, path: &Path) -> Change {
        let settings = serde_json::from_value(json!({
            "version": 1,
            "connections": {"meridian": {"provider": "meridian"}},
            "routes": {"genius": {"targets": [{"connection": "meridian", "model": "opus"}]}, "smart": {"targets": []}},
        }))
        .unwrap();
        prepare_with(client, path, &settings)
    }
    fn prepare_with(client: Client, path: &Path, settings: &Settings) -> Change {
        Change::prepare(
            client,
            path.into(),
            settings,
            "127.0.0.1:8788".parse().unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn claude_gets_every_route_that_speaks_messages() {
        let settings: Settings = serde_json::from_value(json!({
            "version": 1,
            "connections": {
                "claude": {"provider": "meridian"}, "gpt": {"provider": "chatgpt"},
                "ollama": {"provider": "ollama-cloud"}, "go": {"provider": "opencode-go"},
            },
            "routes": {
                "genius": {"targets": [{"connection":"claude", "model":"opus"}]},
                "smart": {"targets": []},
                "cloud": {"mode": "spread", "targets": [{"connection":"ollama", "model":"m"}, {"connection":"go", "model":"m"}]},
                "seat": {"targets": [{"connection":"claude", "model":"gpt-6"}]},
                "mixed": {"targets": [{"connection":"claude", "model":"opus"}, {"connection":"gpt", "model":"gpt-6"}]},
            }
        }))
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, json!({"model":"ultra", "other":true}).to_string()).unwrap();
        let change = prepare_with(Client::Claude, &path, &settings);
        let doc: Value = serde_json::from_str(&change.after).unwrap();
        let models: Vec<_> = doc["modelPicker"]["options"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["model"].as_str().unwrap())
            .collect();
        assert_eq!(models, ["cloud", "genius"]);
        assert_eq!(doc["model"], "genius");
        assert_eq!(doc["other"], true);
    }

    #[test]
    fn yaml_preview_preserves_custom_provider_and_reveals_removed_models() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("models.yml");
        let text = "# my settings\nproviders:\n  custom: {apiKey: PRIVATE_TEST_VALUE}\n  rproxy:\n    apiKey: PRIVATE_TEST_VALUE\n    models:\n      - id: obsolete\n";
        fs::write(&path, text).unwrap();
        let change = prepare(Client::Omp, &path);
        assert!(change.preview.contains("Remove rproxy/obsolete"));
        assert!(!change.preview.contains("PRIVATE_TEST_VALUE"));
        assert!(change.after.contains("# my settings"));
        assert!(
            change
                .after
                .contains("custom: {apiKey: PRIVATE_TEST_VALUE}")
        );
        assert!(change.after.contains("apiKey: PRIVATE_TEST_VALUE"));
        change.apply().unwrap();
        let repeated = prepare(Client::Omp, &path);
        assert_eq!(repeated.before.as_ref(), Some(&repeated.after));
    }

    #[test]
    fn jsonc_preserves_comments_and_checks_for_racing_edits() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("opencode.jsonc");
        let text = "{\n // Keep this comment\n \"providers\":{\"another\":{},\"rproxy\":{\"models\":{\"old\":{}}}},\n}\n";
        fs::write(&path, text).unwrap();
        let change = prepare(Client::OpenCode, &path);
        assert!(change.preview.contains("Remove rproxy/old"));
        assert!(change.after.contains("// Keep this comment"));
        assert!(change.after.contains("\"another\""));
        fs::write(&path, "{}").unwrap();
        assert!(change.apply().is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "{}");
        prepare(Client::OpenCode, &path).apply().unwrap();
        let repeated = prepare(Client::OpenCode, &path);
        assert_eq!(repeated.before.as_ref(), Some(&repeated.after));
    }

    #[test]
    fn claude_preserves_custom_picker_and_existing_credential() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("settings.json");
        let text = json!({"env":{"ANTHROPIC_AUTH_TOKEN":"PRIVATE_TEST_VALUE","ANTHROPIC_BASE_URL":"https://example.test/PRIVATE_TEST_VALUE"},"model":"private-model","modelPicker":{"options":[{"model":"mine","label":"My model"},{"model":"old","label":"rproxy/old"}]}});
        fs::write(&path, text.to_string()).unwrap();
        let change = prepare(Client::Claude, &path);
        assert!(!change.preview.contains("PRIVATE_TEST_VALUE"));
        assert!(change.preview.contains("Remove rproxy/old"));
        assert!(change.preview.contains("private-model ->"));
        let doc: Value = serde_json::from_str(&change.after).unwrap();
        assert_eq!(doc["env"]["ANTHROPIC_AUTH_TOKEN"], "PRIVATE_TEST_VALUE");
        assert_eq!(
            doc["modelPicker"]["options"][0],
            text["modelPicker"]["options"][0]
        );
        assert!(
            !doc["modelPicker"]["options"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["model"] == "chatgpt")
        );
        change.apply().unwrap();
        let repeated = prepare(Client::Claude, &path);
        assert_eq!(repeated.before.as_ref(), Some(&repeated.after));
    }
}
