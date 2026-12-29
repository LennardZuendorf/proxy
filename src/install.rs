//! Install client plugins and profiles.
mod codex;

use crate::{connect::Client, provider_setup, settings};
use jsonc_parser::{
    ParseOptions,
    cst::{CstInputValue, CstNode, CstObject, CstRootNode},
};
use serde_json::{Value, json};
use std::{
    env,
    error::Error,
    fs::{self, OpenOptions},
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    process::Command,
    str::FromStr,
};
use yaml_edit::{YamlFile, YamlNode};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
pub(crate) const USAGE: &str = "Usage: rproxy install [omp|opencode|pi|codex] [--dry-run]";
const ASSETS: &[(&str, &[u8])] = &[
    (
        "omp/package.json",
        include_bytes!("../plugins/omp/package.json"),
    ),
    ("omp/index.ts", include_bytes!("../plugins/omp/index.ts")),
    ("omp/ensure.ts", include_bytes!("../plugins/omp/ensure.ts")),
    ("omp/feed.ts", include_bytes!("../plugins/omp/feed.ts")),
    (
        "omp/session.ts",
        include_bytes!("../plugins/omp/session.ts"),
    ),
    (
        "omp/skills/rproxy/SKILL.md",
        include_bytes!("../plugins/omp/skills/rproxy/SKILL.md"),
    ),
    (
        "opencode/package.json",
        include_bytes!("../plugins/opencode/package.json"),
    ),
    (
        "opencode/index.ts",
        include_bytes!("../plugins/opencode/index.ts"),
    ),
    (
        "pi/package.json",
        include_bytes!("../plugins/pi/package.json"),
    ),
    ("pi/index.ts", include_bytes!("../plugins/pi/index.ts")),
];
const EXECUTABLE_MANIFESTS: &[&str] = &["omp/rproxy-install.json", "pi/rproxy-install.json"];
const MARKER: &str = "rproxy managed client packages v1\n";
pub(crate) fn data_dir() -> Result<PathBuf> {
    let home = PathBuf::from(env::var_os("HOME").ok_or("HOME is unset")?);
    let data = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".local/share"));
    Ok(data.join("rproxy"))
}
fn available(name: &str) -> bool {
    env::var_os("PATH").is_some_and(|path| env::split_paths(&path).any(|p| p.join(name).is_file()))
}
fn read(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
fn no_symlinks(path: &Path) -> Result<()> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(format!("Refusing symlink at {}", path.display()).into());
        }
        if meta.is_dir() {
            for entry in fs::read_dir(path)? {
                no_symlinks(&entry?.path())?;
            }
        }
    }
    Ok(())
}
fn check_owned_tree(root: &Path, path: &Path) -> Result<()> {
    let relative = path.strip_prefix(root)?;
    let allowed = [
        "",
        ".rproxy-managed",
        "omp",
        "omp/package.json",
        "omp/index.ts",
        "omp/feed.ts",
        "omp/ensure.ts",
        "omp/session.ts",
        "omp/rproxy-install.json",
        "omp/skills",
        "omp/skills/rproxy",
        "omp/skills/rproxy/SKILL.md",
        "opencode",
        "opencode/package.json",
        "opencode/index.ts",
        "pi",
        "pi/package.json",
        "pi/index.ts",
        "pi/rproxy-install.json",
    ];
    if !allowed.iter().any(|name| relative == Path::new(name)) {
        return Err(format!("Unowned file in managed packages: {}", path.display()).into());
    }
    if path.is_dir() {
        for entry in fs::read_dir(path)? {
            check_owned_tree(root, &entry?.path())?;
        }
    }
    Ok(())
}
fn tree_bytes(
    root: &Path,
    path: &Path,
    out: &mut std::collections::BTreeMap<PathBuf, Vec<u8>>,
) -> Result<()> {
    if path.is_dir() {
        for entry in fs::read_dir(path)? {
            tree_bytes(root, &entry?.path(), out)?;
        }
    } else {
        out.insert(path.strip_prefix(root)?.to_path_buf(), fs::read(path)?);
    }
    Ok(())
}
fn snapshot_tree(root: &Path) -> Result<std::collections::BTreeMap<PathBuf, Vec<u8>>> {
    no_symlinks(root)?;
    check_owned_tree(root, root)?;
    let mut result = std::collections::BTreeMap::new();
    tree_bytes(root, root, &mut result)?;
    Ok(result)
}
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn swap_directories(a: &Path, b: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let a = CString::new(a.as_os_str().as_bytes())?;
    let b = CString::new(b.as_os_str().as_bytes())?;
    #[cfg(target_os = "macos")]
    let result = unsafe {
        libc::renameatx_np(
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_SWAP,
        )
    };
    #[cfg(target_os = "linux")]
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn swap_directories(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::Error::other(
        "Atomic plugin updates are unsupported on this platform",
    ))
}
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn publish_new(a: &Path, b: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let a = CString::new(a.as_os_str().as_bytes())?;
    let b = CString::new(b.as_os_str().as_bytes())?;
    #[cfg(target_os = "macos")]
    let result = unsafe {
        libc::renameatx_np(
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_EXCL,
        )
    };
    #[cfg(target_os = "linux")]
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) fn publish_new(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::Error::other(
        "Atomic directory publication is unsupported on this platform",
    ))
}
#[cfg(unix)]
fn identity(path: &Path) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let m = fs::symlink_metadata(path)?;
    Ok((m.dev(), m.ino()))
}
fn stage(root: &Path, exe: &Path) -> Result<()> {
    if fs::symlink_metadata(root).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(format!("Refusing symlink at {}", root.display()).into());
    }
    fs::create_dir_all(root)?;
    let mut lock_options = OpenOptions::new();
    lock_options
        .create(true)
        .truncate(false)
        .read(true)
        .write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        lock_options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let _lock = lock_options.open(root.join(".install-lock"))?;
    if !_lock.metadata()?.is_file() {
        return Err("Installer lock is not a regular file".into());
    }
    _lock.lock()?;
    let dest = root.join("plugins");
    let initial_identity = if dest.exists() {
        #[cfg(unix)]
        let before = identity(&dest)?;
        let contents = snapshot_tree(&dest)?;
        if contents
            .get(Path::new(".rproxy-managed"))
            .map(Vec::as_slice)
            != Some(MARKER.as_bytes())
        {
            return Err(format!(
                "{} is not owned by rproxy; move it before installing",
                dest.display()
            )
            .into());
        }
        #[cfg(unix)]
        {
            if identity(&dest)? != before {
                return Err("Managed plugin directory changed during installation; retry".into());
            }
            Some((before, contents))
        }
        #[cfg(not(unix))]
        {
            return Err("Atomic plugin updates are unsupported on this platform".into());
        }
    } else if fs::symlink_metadata(&dest).is_ok() {
        return Err(format!("{} is not a managed directory", dest.display()).into());
    } else {
        None
    };
    let temp = tempfile::Builder::new()
        .prefix(".plugins-")
        .tempdir_in(root)?;
    for (name, bytes) in ASSETS {
        let path = temp.path().join(name);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, bytes)?;
    }
    let executable_manifest = serde_json::to_vec(&json!({"rproxyExecutable":exe}))?;
    for name in EXECUTABLE_MANIFESTS {
        fs::write(temp.path().join(name), &executable_manifest)?;
    }
    fs::write(temp.path().join(".rproxy-managed"), MARKER)?;
    if let Some((expected_identity, expected_contents)) = initial_identity {
        // Avoid publishing a partial update if this generation is already current.
        let identical = ASSETS
            .iter()
            .all(|(name, bytes)| fs::read(dest.join(name)).is_ok_and(|v| v == *bytes))
            && EXECUTABLE_MANIFESTS
                .iter()
                .all(|name| fs::read(dest.join(name)).is_ok_and(|v| v == executable_manifest));
        if identical {
            return Ok(());
        }
        #[cfg(unix)]
        if identity(&dest)? != expected_identity || snapshot_tree(&dest)? != expected_contents {
            return Err("Managed plugin directory changed during installation; retry".into());
        }
        swap_directories(temp.path(), &dest)?;
        #[cfg(unix)]
        if identity(temp.path()).ok() != Some(expected_identity)
            || snapshot_tree(temp.path()).ok().as_ref() != Some(&expected_contents)
        {
            let recovery = temp.keep();
            return Err(format!("Plugin directory changed during installation; preserved displaced files at {}. Inspect and restore them manually.", recovery.display()).into());
        }
        return Ok(());
    }
    publish_new(temp.path(), &dest)?;
    Ok(())
}
fn input_value(value: &Value) -> CstInputValue {
    match value {
        Value::String(s) => CstInputValue::String(s.clone()),
        Value::Object(o) => {
            CstInputValue::Object(o.iter().map(|(k, v)| (k.clone(), input_value(v))).collect())
        }
        Value::Array(a) => CstInputValue::Array(a.iter().map(input_value).collect()),
        Value::Bool(v) => CstInputValue::Bool(*v),
        Value::Null => CstInputValue::Null,
        Value::Number(n) => CstInputValue::Number(n.to_string()),
    }
}
struct Config {
    path: PathBuf,
    before: Option<String>,
    after: String,
}
fn unique_json(obj: &CstObject) -> Result<()> {
    let mut keys = std::collections::BTreeSet::new();
    for prop in obj.properties() {
        let name = prop.decoded_name().ok_or("Invalid JSON property name")?;
        if !keys.insert(name) {
            return Err("Duplicate JSON configuration key; resolve it and retry".into());
        }
        if let Some(value) = prop.value() {
            unique_json_node(&value)?;
        }
    }
    Ok(())
}
fn unique_json_node(node: &CstNode) -> Result<()> {
    if let Some(obj) = node.as_object() {
        unique_json(&obj)?;
    }
    if let Some(array) = node.as_array() {
        for entry in array.elements() {
            unique_json_node(&entry)?;
        }
    }
    Ok(())
}
fn unique_yaml(map: &yaml_edit::Mapping) -> Result<()> {
    let mut keys = std::collections::BTreeSet::new();
    for (key, value) in map.iter() {
        let key = key.as_scalar().ok_or("Unsupported YAML key")?.as_string();
        if !keys.insert(key) {
            return Err("Duplicate YAML configuration key; resolve it and retry".into());
        }
        unique_yaml_node(&value)?;
    }
    Ok(())
}
fn unique_yaml_node(node: &YamlNode) -> Result<()> {
    if let Some(map) = node.as_mapping() {
        unique_yaml(map)?;
    }
    if let Some(seq) = node.as_sequence() {
        for value in seq.values() {
            unique_yaml_node(&value)?;
        }
    }
    Ok(())
}
fn keys_are(value: &Value, allowed: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|o| o.keys().all(|key| allowed.contains(&key.as_str())))
}
fn loopback_url(value: &Value, suffix: &str) -> bool {
    value
        .as_str()
        .and_then(|s| s.strip_prefix("http://"))
        .and_then(|s| s.strip_suffix(suffix))
        .and_then(|s| s.parse::<std::net::SocketAddr>().ok())
        .is_some_and(|addr| addr.ip().is_loopback())
}
fn generated_opencode(value: &Value) -> bool {
    keys_are(value, &["name", "package", "settings", "models"])
        && value["name"] == "rproxy"
        && value["package"] == "@opencode/ai/providers/anthropic-compatible"
        && keys_are(&value["settings"], &["baseURL", "apiKey"])
        && value["settings"]["apiKey"] == "local-placeholder"
        && loopback_url(&value["settings"]["baseURL"], "/v1")
        && value["models"].as_object().is_some_and(|models| {
            models.iter().all(|(id, model)| {
                keys_are(model, &["name", "package", "capabilities"])
                    && model["name"] == *id
                    && matches!(
                        model["package"].as_str(),
                        Some(
                            "@opencode/ai/providers/anthropic-compatible"
                                | "@opencode/ai/providers/openai-compatible/responses"
                        )
                    )
                    && model["capabilities"] == json!({"tools":true})
            })
        })
}
fn yaml_value(node: &YamlNode) -> Result<Value> {
    if let Some(s) = node.as_scalar() {
        return Ok(Value::String(s.as_string()));
    }
    if let Some(sequence) = node.as_sequence() {
        return Ok(Value::Array(
            sequence
                .values()
                .map(|n| yaml_value(&n))
                .collect::<Result<Vec<_>>>()?,
        ));
    }
    if let Some(mapping) = node.as_mapping() {
        let mut result = serde_json::Map::new();
        for (key, value) in mapping.iter() {
            let key = key.as_scalar().ok_or("Non-scalar YAML key")?.as_string();
            if result.insert(key, yaml_value(&value)?).is_some() {
                return Err("Duplicate YAML key".into());
            }
        }
        return Ok(Value::Object(result));
    }
    Err("Unsupported YAML value in provider".into())
}
fn generated_omp(value: &Value) -> bool {
    keys_are(value, &["baseUrl", "api", "apiKey", "headers", "models"])
        && loopback_url(&value["baseUrl"], "")
        && value["api"] == "anthropic-messages"
        && value["apiKey"] == "local-placeholder"
        && value["headers"] == json!({"x-meridian-agent":"pi"})
        && value["models"].as_array().is_some_and(|models| {
            models.iter().all(|model| {
                keys_are(model, &["id", "name", "api", "baseUrl", "compat"])
                    && model["id"].as_str().is_some()
                    && model["id"] == model["name"]
                    && model["baseUrl"].as_str().is_some_and(|s| {
                        let base = value["baseUrl"].as_str().unwrap_or("");
                        if model["api"] == "anthropic-messages" {
                            s == base
                        } else {
                            s == format!("{base}/v1")
                        }
                    })
                    && match model["api"].as_str() {
                        Some("anthropic-messages") => model.get("compat").is_none(),
                        Some("openai-responses") => {
                            keys_are(&model["compat"], &["statefulResponses"])
                                && (model["compat"]["statefulResponses"] == false
                                    || model["compat"]["statefulResponses"] == "false")
                        }
                        _ => false,
                    }
            })
        })
}
fn omp_config(path: PathBuf) -> Result<Option<Config>> {
    let before = read(&path)?;
    let Some(text) = before.as_deref() else {
        return Ok(None);
    };
    if path.extension().is_some_and(|e| e == "json") {
        let root = CstRootNode::parse(text, &ParseOptions::default())?;
        unique_json(&root.object_value().ok_or("Expected OMP JSON object")?)?;
        let doc: Value = serde_json::from_str(text)?;
        let Some(old) = doc.pointer("/providers/rproxy") else {
            return Ok(None);
        };
        if !generated_omp(old) {
            return Err(format!(
                "Static providers.rproxy in {} is not recognized; remove it manually and retry",
                path.display()
            )
            .into());
        }
        root.object_value()
            .and_then(|o| o.object_value("providers"))
            .and_then(|o| o.get("rproxy"))
            .ok_or("Missing provider")?
            .remove();
        println!(
            "Remove recognized static providers.rproxy from {} to avoid duplicate models.",
            path.display()
        );
        return Ok(Some(Config {
            path,
            before,
            after: root.to_string(),
        }));
    }
    let file = YamlFile::from_str(text).map_err(|_| "Invalid OMP YAML")?;
    if file.documents().count() != 1 {
        return Err("Expected one OMP YAML document".into());
    }
    let root = file
        .document()
        .and_then(|d| d.as_mapping())
        .ok_or("Expected an OMP YAML mapping")?;
    unique_yaml(&root)?;
    let Some(providers) = root.get_mapping("providers") else {
        return Ok(None);
    };
    let Some(old) = providers.get("rproxy") else {
        return Ok(None);
    };
    if !generated_omp(&yaml_value(&old)?) {
        return Err(format!(
            "Static providers.rproxy in {} is not recognized; remove it manually and retry",
            path.display()
        )
        .into());
    }
    providers.remove("rproxy");
    println!(
        "Remove recognized static providers.rproxy from {} to avoid duplicate models.",
        path.display()
    );
    Ok(Some(Config {
        path,
        before,
        after: file.to_string(),
    }))
}
fn is_rproxy_plugin(declared: &str, config: &Path, package: &Path) -> bool {
    if declared == "rproxy-opencode"
        || declared.starts_with("rproxy-opencode@")
        || Some(declared) == package.to_str()
    {
        return true;
    }
    let local = Path::new(declared.strip_prefix("file://").unwrap_or(declared));
    let candidates = [
        local.to_path_buf(),
        config.parent().unwrap_or(Path::new(".")).join(local),
    ];
    candidates.iter().any(|p| {
        (fs::canonicalize(p)
            .ok()
            .zip(fs::canonicalize(package).ok())
            .is_some_and(|(a, b)| a == b))
            || fs::read(p.join("package.json"))
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .is_some_and(|manifest| manifest["name"] == "rproxy-opencode")
    })
}
fn check_opencode_content(text: &str, label: &str, location: &Path, package: &Path) -> Result<()> {
    if text.trim().is_empty() {
        return Ok(());
    }
    let root = CstRootNode::parse(text, &ParseOptions::default())
        .map_err(|_| format!("Invalid OpenCode config {label}"))?;
    let obj = root
        .object_value()
        .ok_or_else(|| format!("Expected object in OpenCode config {label}"))?;
    unique_json(&obj).map_err(|e| format!("{label}: {e}"))?;
    let doc: Value = jsonc_parser::parse_to_serde_value(text, &Default::default())
        .map_err(|_| format!("Invalid OpenCode config {label}"))?;
    if doc.pointer("/providers/rproxy").is_some() {
        return Err(format!(
            "OpenCode also loads {label}; remove its providers.rproxy entry and retry"
        )
        .into());
    }
    if doc
        .get("plugins")
        .and_then(Value::as_array)
        .is_some_and(|plugins| {
            plugins.iter().any(|v| {
                v.as_str()
                    .or_else(|| v.get("package").and_then(Value::as_str))
                    .is_some_and(|s| is_rproxy_plugin(s, location, package))
            })
        })
    {
        return Err(format!(
            "OpenCode also loads {label}; remove its rproxy plugin entry and retry"
        )
        .into());
    }
    Ok(())
}
fn check_opencode_layers(primary: &Path, package: &Path) -> Result<()> {
    if let Some(inline) = env::var_os("OPENCODE_CONFIG_CONTENT").filter(|v| !v.is_empty()) {
        let text = inline
            .into_string()
            .map_err(|_| "Invalid OPENCODE_CONFIG_CONTENT")?;
        check_opencode_content(
            &text,
            "OPENCODE_CONFIG_CONTENT",
            &env::current_dir()?.join("opencode.json"),
            package,
        )?;
    }
    let home = PathBuf::from(env::var_os("HOME").ok_or("HOME is unset")?);
    let global = env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"))
        .join("opencode");
    let mut directories = vec![global];
    if let Some(dir) = env::var_os("OPENCODE_CONFIG_DIR").filter(|v| !v.is_empty()) {
        directories.push(PathBuf::from(dir));
    }
    for ancestor in env::current_dir()?.ancestors() {
        directories.push(ancestor.to_path_buf());
        directories.push(ancestor.join(".opencode"));
    }
    #[cfg(target_os = "macos")]
    directories.push(PathBuf::from("/Library/Application Support/opencode"));
    #[cfg(target_os = "linux")]
    directories.push(PathBuf::from("/etc/opencode"));
    let mut candidates: Vec<PathBuf> = directories
        .into_iter()
        .flat_map(|dir| [dir.join("opencode.jsonc"), dir.join("opencode.json")])
        .collect();
    if let Some(path) = env::var_os("OPENCODE_CONFIG").filter(|v| !v.is_empty()) {
        candidates.push(PathBuf::from(path));
    }
    let canonical_primary = fs::canonicalize(primary).ok();
    let mut seen = std::collections::BTreeSet::new();
    for candidate in candidates {
        let canonical = match fs::canonicalize(&candidate) {
            Ok(path) => path,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => {
                return Err(format!(
                    "Cannot inspect OpenCode config {}: {e}",
                    candidate.display()
                )
                .into());
            }
        };
        if canonical_primary.as_ref() == Some(&canonical) || !seen.insert(canonical.clone()) {
            continue;
        }
        let text = fs::read_to_string(&canonical).map_err(|e| {
            format!(
                "Cannot inspect OpenCode config {}: {e}",
                candidate.display()
            )
        })?;
        check_opencode_content(&text, &candidate.display().to_string(), &candidate, package)?;
    }
    Ok(())
}
fn opencode_config(path: PathBuf, package: &Path, exe: &Path) -> Result<Config> {
    let before = read(&path)?;
    let text = before
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("{}\n");
    let doc: Value = jsonc_parser::parse_to_serde_value(text, &Default::default())
        .map_err(|_| "Invalid OpenCode JSONC")?;
    if !doc.is_object() {
        return Err("Expected OpenCode configuration object".into());
    }
    if let Some(old) = doc.pointer("/providers/rproxy") {
        if !generated_opencode(old) {
            return Err(format!("Static providers.rproxy in {} overlaps the plugin and is not a recognized generated block; remove it manually and retry", path.display()).into());
        }
        println!(
            "Remove recognized static providers.rproxy from {} to avoid duplicate models.",
            path.display()
        );
    }
    let root =
        CstRootNode::parse(text, &ParseOptions::default()).map_err(|_| "Invalid OpenCode JSONC")?;
    let obj = root
        .object_value()
        .ok_or("Expected OpenCode configuration object")?;
    unique_json(&obj)?;
    if doc.pointer("/providers/rproxy").is_some() {
        obj.object_value("providers")
            .ok_or("Expected providers object")?
            .get("rproxy")
            .ok_or("Missing provider")?
            .remove();
    }
    let plugins = obj
        .array_value_or_create("plugins")
        .ok_or("Expected OpenCode plugins array")?;
    let desired = json!({"package":package,"options":{"rproxyExecutable":exe}});
    let mut found = false;
    for entry in plugins.elements() {
        let value: Value =
            jsonc_parser::parse_to_serde_value(&entry.to_string(), &Default::default())?;
        let declared = value
            .as_str()
            .or_else(|| value.get("package").and_then(Value::as_str));
        if declared == package.to_str() && value.is_object() {
            let owned = package
                .parent()
                .and_then(|p| fs::read_to_string(p.join(".rproxy-managed")).ok())
                .as_deref()
                == Some(MARKER);
            if found
                || !owned
                || !keys_are(&value, &["package", "options"])
                || !keys_are(&value["options"], &["rproxyExecutable"])
                || !value["options"]["rproxyExecutable"].is_string()
            {
                return Err(
                    "Conflicting rproxy OpenCode plugin registration; remove it and retry".into(),
                );
            }
            if value != desired {
                entry
                    .as_object()
                    .and_then(|o| o.object_value("options"))
                    .and_then(|o| o.get("rproxyExecutable"))
                    .ok_or("Missing executable option")?
                    .set_value(CstInputValue::String(exe.to_string_lossy().to_string()));
            }
            found = true;
        } else if let Some(declared) = declared
            && is_rproxy_plugin(declared, &path, package)
        {
            return Err(
                "Conflicting native rproxy OpenCode plugin registration; remove it and retry"
                    .into(),
            );
        }
    }
    if !found {
        plugins.append(input_value(&desired));
    }
    Ok(Config {
        path,
        before,
        after: root.to_string(),
    })
}
fn writable_config_path(path: PathBuf) -> Result<PathBuf> {
    match fs::symlink_metadata(&path) {
        Ok(_) => Ok(fs::canonicalize(&path)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(path),
        Err(e) => Err(e.into()),
    }
}

fn pi_path(base: &Path, home: &Path, path: &Path) -> PathBuf {
    if let Ok(relative) = path.strip_prefix("~") {
        home.join(relative)
    } else {
        base.join(path)
    }
}

fn is_pi_package(path: &Path) -> bool {
    fs::read(path.join("package.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .is_some_and(|manifest| manifest["name"] == "rproxy-pi")
}

fn is_pi_registration(path: &Path) -> bool {
    if path.is_file() {
        path.file_name().is_some_and(|name| name == "index.ts")
            && path.parent().is_some_and(is_pi_package)
    } else {
        is_pi_package(path)
    }
}

fn pi_registration(text: &str, config: &Path, home: &Path, package: &Path) -> Result<bool> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.is_empty() {
        return Ok(false);
    }
    let doc: Value = serde_json::from_str(text)
        .map_err(|_| format!("Invalid Pi config {}", config.display()))?;
    if !doc.is_object() {
        return Err(format!("Expected object in Pi config {}", config.display()).into());
    }
    let base = config.parent().ok_or("Missing Pi config directory")?;
    if doc
        .get("extensions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .any(|source| {
            fs::canonicalize(pi_path(base, home, Path::new(source)))
                .is_ok_and(|path| is_pi_registration(&path))
        })
    {
        return Err(format!(
            "Conflicting rproxy Pi extension in {}; remove the alternate registration and retry",
            config.display()
        )
        .into());
    }
    let Some(entries) = doc.get("packages") else {
        return Ok(false);
    };
    let entries = entries
        .as_array()
        .ok_or_else(|| format!("Expected packages array in {}", config.display()))?;
    let managed = fs::canonicalize(package).ok();
    let mut found = false;
    for entry in entries {
        let source = entry
            .as_str()
            .or_else(|| entry.get("source").and_then(Value::as_str))
            .ok_or_else(|| format!("Invalid package source in {}", config.display()))?
            .trim();
        let local = pi_path(base, home, Path::new(source));
        let canonical = fs::canonicalize(&local).ok();
        if local == package
            || canonical
                .as_ref()
                .zip(managed.as_ref())
                .is_some_and(|(a, b)| a == b)
        {
            if found {
                return Err(format!("Duplicate rproxy Pi package in {}", config.display()).into());
            }
            found = true;
        } else if source
            .strip_prefix("npm:")
            .is_some_and(|spec| spec == "rproxy-pi" || spec.starts_with("rproxy-pi@"))
            || canonical.as_deref().is_some_and(is_pi_registration)
        {
            return Err(format!(
                "Conflicting rproxy Pi package in {}; remove the alternate registration and retry",
                config.display()
            )
            .into());
        }
    }
    Ok(found)
}

fn check_pi_auto_extensions(dir: &Path) -> Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name == "node_modules" {
            continue;
        }
        let path = entry.path();
        let Ok(resolved) = fs::canonicalize(&path) else {
            continue;
        };
        let discoverable = resolved.is_dir()
            || (resolved.is_file() && (name.ends_with(".ts") || name.ends_with(".js")));
        if discoverable && is_pi_registration(&resolved) {
            return Err(format!(
                "Conflicting auto-discovered rproxy Pi extension at {}; remove it and retry",
                path.display()
            )
            .into());
        }
    }
    Ok(())
}

fn pi_config(package: &Path) -> Result<Config> {
    let home = PathBuf::from(env::var_os("HOME").ok_or("HOME is unset")?);
    let cwd = env::current_dir()?;
    let agent = env::var_os("PI_CODING_AGENT_DIR")
        .filter(|value| !value.is_empty())
        .map(|path| pi_path(&cwd, &home, Path::new(&path)))
        .unwrap_or_else(|| home.join(".pi/agent"));
    check_pi_auto_extensions(&agent.join("extensions"))?;
    check_pi_auto_extensions(&cwd.join(".pi/extensions"))?;
    let models = agent.join("models.json");
    if let Some(text) = read(&models)?.filter(|content| !content.is_empty()) {
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let options = ParseOptions {
            allow_trailing_commas: false,
            ..Default::default()
        };
        let doc: Value = jsonc_parser::parse_to_serde_value(text, &options)
            .map_err(|_| format!("Invalid Pi config {}", models.display()))?;
        if doc.pointer("/providers/rproxy").is_some() {
            return Err(format!(
                "Static providers.rproxy in {} overlaps the Pi plugin",
                models.display()
            )
            .into());
        }
    }

    let project = cwd.join(".pi/settings.json");
    if let Some(text) = read(&project)? {
        pi_registration(&text, &project, &home, package)?;
    }
    let path = agent.join("settings.json");
    println!("  Pi packages: {}", path.display());
    let before = read(&path)?;
    let text = before.as_deref().unwrap_or("");
    let registered = pi_registration(text, &path, &home, package)?;
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    let bom = &text[..text.len() - body.len()];
    let root = CstRootNode::parse(
        if body.is_empty() { "{}\n" } else { body },
        &Default::default(),
    )
    .map_err(|_| format!("Invalid Pi config {}", path.display()))?;
    let obj = root
        .object_value()
        .ok_or("Expected Pi configuration object")?;
    unique_json(&obj)?;
    if !registered {
        let packages = obj
            .array_value_or_create("packages")
            .ok_or("Expected Pi packages array")?;
        packages.append(CstInputValue::String(
            package
                .to_str()
                .ok_or("Pi package path must be valid UTF-8")?
                .to_owned(),
        ));
    }
    Ok(Config {
        path,
        after: format!("{bom}{root}"),
        before,
    })
}

struct PiSettingsLock(PathBuf);

impl Drop for PiSettingsLock {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}

fn lock_pi_config(config: &Config) -> Result<PiSettingsLock> {
    fs::create_dir_all(config.path.parent().ok_or("Missing Pi config directory")?)?;
    let lock = config.path.with_file_name("settings.json.lock");
    fs::create_dir(&lock).map_err(|error| {
        let message = format!("Cannot lock Pi settings at {}: {error}", lock.display());
        if error.kind() == io::ErrorKind::AlreadyExists {
            format!(
                "{message}. Close Pi and any rproxy installer before removing a stale lock directory."
            )
        } else {
            message
        }
    })?;
    let guard = PiSettingsLock(lock);
    let path = writable_config_path(config.path.clone())?;
    if read(&path)?.as_deref() != config.before.as_deref() {
        return Err("Pi settings changed during installation; retry".into());
    }
    Ok(guard)
}

fn omp_link(package: &Path) -> Result<()> {
    let output = Command::new("omp")
        .args(["plugin", "list", "--json"])
        .output()?;
    if !output.status.success() {
        return Err("Could not inspect OMP plugins".into());
    }
    let listing: Value = serde_json::from_slice(&output.stdout)?;
    for row in listing
        .get("npm")
        .and_then(Value::as_array)
        .ok_or("Unexpected OMP plugin list")?
    {
        if row.get("name").and_then(Value::as_str) == Some("rproxy-omp") {
            let linked = row
                .get("path")
                .and_then(Value::as_str)
                .ok_or("OMP rproxy registration has no path")?;
            if fs::canonicalize(linked).ok() == fs::canonicalize(package).ok()
                && fs::canonicalize(package).is_ok()
            {
                return Ok(());
            }
            return Err(
                "OMP already has an unmanaged rproxy-omp registration; unlink it and retry".into(),
            );
        }
    }
    let output = Command::new("omp")
        .args(["plugin", "link"])
        .arg(package)
        .arg("--scope=user")
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "OMP link failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(())
}
pub async fn run(client: Option<&str>, dry_run: bool) -> Result<()> {
    let selected = match client {
        Some("omp") => "omp",
        Some("opencode") => "opencode",
        Some("pi") => "pi",
        Some("codex") => "codex",
        Some(_) => return Err(USAGE.into()),
        None if dry_run => {
            println!(
                "Preview: rproxy install [omp|opencode|pi|codex] registers the chosen client plugin or profile."
            );
            return Ok(());
        }
        None if !io::stdin().is_terminal() || !io::stdout().is_terminal() => {
            return Err("Pass a client: rproxy install omp, opencode, pi, or codex".into());
        }
        None => {
            println!("Installed clients:");
            if available("omp") {
                println!("  1. OMP");
            }
            if available("opencode") {
                println!("  2. OpenCode");
            }
            if available("pi") {
                println!("  3. Pi");
            }
            if available("codex") {
                println!("  4. Codex CLI");
            }
            print!("Choose a client number, or Enter to cancel: ");
            io::stdout().flush()?;
            let mut answer = String::new();
            io::stdin().read_line(&mut answer)?;
            match answer.trim() {
                "1" if available("omp") => "omp",
                "2" if available("opencode") => "opencode",
                "3" if available("pi") => "pi",
                "4" if available("codex") => "codex",
                "" => return Ok(()),
                _ => return Err("Unknown or unavailable client".into()),
            }
        }
    };
    if selected == "codex" {
        return codex::run(dry_run);
    }
    let root = data_dir()?;
    let exe = env::current_exe()?.canonicalize()?;
    let package = root.join("plugins").join(selected);
    println!(
        "{}: stage packages at {}; register {}",
        if dry_run { "Preview" } else { "Install" },
        root.join("plugins").display(),
        selected
    );
    let config = match selected {
        "opencode" => {
            let path = writable_config_path(Client::OpenCode.path()?)?;
            check_opencode_layers(&path, &package)?;
            Some(opencode_config(path, &package, &exe)?)
        }
        "pi" => Some(pi_config(&package)?),
        _ => omp_config(writable_config_path(Client::Omp.path()?)?)?,
    };
    if dry_run {
        return Ok(());
    }
    let pi_lock = match &config {
        Some(config) if selected == "pi" && config.before.as_deref() != Some(&config.after) => {
            Some(lock_pi_config(config)?)
        }
        _ => None,
    };
    stage(&root, &exe)?;
    if selected == "omp" {
        omp_link(&package)?;
    }
    if let Some(config) = config
        && config.before.as_deref() != Some(&config.after)
    {
        let path = if selected == "pi" {
            writable_config_path(config.path)?
        } else {
            config.path
        };
        settings::replace_if_unchanged(
            &path,
            config.before.as_deref().map(str::as_bytes),
            config.after.as_bytes(),
        )?;
    }
    drop(pi_lock);
    println!("Registered {selected}. Restart the client to load the plugin.");
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        println!("Run rproxy provider connect to map providers.");
        println!("Scripted preview: rproxy alias set genius --primary meridian/fable --dry-run");
        println!("Scripted preview: rproxy alias set smart --primary meridian/opus --dry-run");
        return Ok(());
    }
    let setup: Result<()> = async {
        let rows = provider_setup::discover(None).await?;
        let snapshot = settings::Snapshot::read(settings::path()?)?;
        provider_setup::wizard(snapshot, &rows)
    }
    .await;
    if let Err(e) = setup {
        eprintln!(
            "Client registered; provider setup failed: {e}. Run rproxy provider connect to retry."
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publication_does_not_replace_a_competing_directory() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let dest = temp.path().join("dest");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&dest).unwrap();
        fs::write(dest.join("keep"), "winner").unwrap();
        assert!(publish_new(&source, &dest).is_err());
        assert_eq!(fs::read_to_string(dest.join("keep")).unwrap(), "winner");
        assert!(source.exists());
    }

    #[cfg(unix)]
    #[test]
    fn lock_symlink_is_rejected_without_creating_target() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("target");
        symlink(&target, temp.path().join(".install-lock")).unwrap();
        assert!(stage(temp.path(), Path::new("/tmp/rproxy")).is_err());
        assert!(!target.exists());
    }

    #[test]
    fn duplicate_json_keys_are_rejected_without_changes() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("opencode.jsonc");
        let input = r#"{"providers":{"rproxy":{"custom":true},"rproxy":{"name":"rproxy","package":"@opencode/ai/providers/anthropic-compatible","settings":{"baseURL":"http://127.0.0.1:8788/v1","apiKey":"local-placeholder"},"models":{}}}}"#;
        fs::write(&path, input).unwrap();
        assert!(
            opencode_config(
                path.clone(),
                Path::new("/tmp/pkg"),
                Path::new("/tmp/rproxy")
            )
            .is_err()
        );
        assert_eq!(fs::read_to_string(path).unwrap(), input);
    }

    #[test]
    fn migration_rejects_unrecognized_provider_and_preserves_winning_edit() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("opencode.jsonc");
        let unknown = r#"{"providers":{"rproxy":{"custom":true}}}"#;
        fs::write(&path, unknown).unwrap();
        assert!(
            opencode_config(
                path.clone(),
                Path::new("/tmp/pkg"),
                Path::new("/tmp/rproxy")
            )
            .is_err()
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), unknown);
        let legacy = r#"{"providers":{"rproxy":{"name":"rproxy","package":"@opencode/ai/providers/anthropic-compatible","settings":{"baseURL":"http://127.0.0.1:8788/v1","apiKey":"local-placeholder"},"models":{}}}}"#;
        fs::write(&path, legacy).unwrap();
        let config = opencode_config(
            path.clone(),
            Path::new("/tmp/pkg"),
            Path::new("/tmp/rproxy"),
        )
        .unwrap();
        fs::write(&path, "{\"winner\":true}").unwrap();
        assert!(
            settings::replace_if_unchanged(
                &path,
                config.before.as_deref().map(str::as_bytes),
                config.after.as_bytes()
            )
            .is_err()
        );
        assert_eq!(fs::read_to_string(path).unwrap(), "{\"winner\":true}");
    }
}
