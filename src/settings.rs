use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Meridian,
    Chatgpt,
}

impl fmt::Display for Provider {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::Meridian => "meridian",
            Self::Chatgpt => "chatgpt",
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub provider: Provider,
    pub model: String,
}

impl Target {
    pub fn parse(input: &str) -> io::Result<Self> {
        let (provider, model) = input
            .split_once('/')
            .ok_or_else(|| invalid("Use provider/model"))?;
        let provider = match provider {
            "meridian" => Provider::Meridian,
            "chatgpt" => Provider::Chatgpt,
            _ => return Err(invalid("Provider must be meridian or chatgpt")),
        };
        Ok(Self {
            provider,
            model: model.into(),
        })
    }
}

impl fmt::Display for Target {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{}/{}", self.provider, self.model)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Alias {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary: Option<Target>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<Target>,
}

impl Alias {
    pub fn messages(&self) -> bool {
        self.primary
            .as_ref()
            .is_some_and(|p| p.provider == Provider::Meridian)
            && self
                .fallback
                .as_ref()
                .is_none_or(|f| f.provider == Provider::Meridian)
    }
    pub fn transport(&self) -> Option<&'static str> {
        self.primary.as_ref().map(|_| {
            if self.messages() {
                "anthropic-messages"
            } else {
                "openai-responses"
            }
        })
    }
}

pub const DEFAULT_ALIASES: [(&str, &str); 4] = [
    ("ultra", "Ultra"),
    ("genius", "Genius"),
    ("responsive", "Responsive"),
    ("efficient", "Efficient"),
];
pub enum TargetEdit {
    Keep,
    Set(Target),
    Clear,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RouteMode {
    #[default]
    Default,
    Pinned,
    Intelligent,
    Saving,
    Spread,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConnectionProvider {
    Meridian,
    Chatgpt,
    #[serde(rename = "ollama-cloud")]
    Ollama,
    OpencodeGo,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Connection {
    pub provider: ConnectionProvider,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_group: Option<String>,
    #[serde(default)]
    pub allow_paid: bool,
    #[serde(default)]
    pub included_only_confirmed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}
impl Connection {
    pub fn key_env(&self) -> Option<&str> {
        self.key_env.as_deref().or(match self.provider {
            ConnectionProvider::Ollama => Some("OLLAMA_API_KEY"),
            ConnectionProvider::OpencodeGo => Some("OPENCODE_API_KEY"),
            _ => None,
        })
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NamedTarget {
    pub connection: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PolicyValues {
    pub five_hour: f64,
    pub weekly: f64,
    pub monthly: f64,
    pub budget: f64,
    pub intelligent_reserve: f64,
    pub saving_reserve: f64,
    pub other: Option<f64>,
}
impl Default for PolicyValues {
    fn default() -> Self {
        Self {
            five_hour: 10.0,
            weekly: 5.0,
            monthly: 5.0,
            budget: 1.0,
            intelligent_reserve: 5.0,
            saving_reserve: 15.0,
            other: None,
        }
    }
}
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RouteConfig {
    pub preferred: Vec<NamedTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saving: Option<Vec<NamedTarget>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<RouteMode>,
    #[serde(default)]
    pub policy: PolicyValues,
    #[serde(default)]
    pub allow_paid: bool,
}
impl RouteConfig {
    pub fn targets(&self, mode: RouteMode) -> &[NamedTarget] {
        if mode == RouteMode::Saving {
            self.saving.as_deref().unwrap_or(&self.preferred)
        } else {
            &self.preferred
        }
    }
}
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(default = "default_aliases")]
    pub aliases: BTreeMap<String, Alias>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub connections: BTreeMap<String, Connection>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub routes: BTreeMap<String, RouteConfig>,
    #[serde(default)]
    pub mode: RouteMode,
}
fn default_aliases() -> BTreeMap<String, Alias> {
    Settings::default().aliases
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            aliases: DEFAULT_ALIASES
                .iter()
                .map(|(name, _)| {
                    (
                        (*name).into(),
                        Alias {
                            primary: None,
                            fallback: None,
                        },
                    )
                })
                .collect(),
            connections: BTreeMap::new(),
            routes: BTreeMap::new(),
            mode: RouteMode::Default,
        }
    }
}

pub fn path() -> io::Result<PathBuf> {
    let dir = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")))
        .ok_or_else(|| io::Error::other("Set HOME or XDG_CONFIG_HOME"))?;
    Ok(dir.join("rproxy/settings.json"))
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

impl Settings {
    pub fn set_alias(
        &mut self,
        name: &str,
        primary: TargetEdit,
        fallback: TargetEdit,
    ) -> io::Result<()> {
        let mut candidate = self.clone();
        let alias = candidate.aliases.entry(name.into()).or_insert(Alias {
            primary: None,
            fallback: None,
        });
        fn apply(slot: &mut Option<Target>, edit: TargetEdit) {
            match edit {
                TargetEdit::Keep => (),
                TargetEdit::Set(target) => *slot = Some(target),
                TargetEdit::Clear => *slot = None,
            }
        }
        apply(&mut alias.primary, primary);
        apply(&mut alias.fallback, fallback);
        candidate.validate()?;
        *self = candidate;
        Ok(())
    }
    pub fn add_missing_defaults(&mut self) -> Vec<(&'static str, bool)> {
        DEFAULT_ALIASES
            .into_iter()
            .map(|(name, _)| {
                let added = if self.aliases.contains_key(name) {
                    false
                } else {
                    self.aliases.insert(
                        name.into(),
                        Alias {
                            primary: None,
                            fallback: None,
                        },
                    );
                    true
                };
                (name, added)
            })
            .collect()
    }
    pub fn effective_mode(&self, alias: &str, session: Option<RouteMode>) -> RouteMode {
        session
            .or_else(|| self.routes.get(alias).and_then(|r| r.mode))
            .unwrap_or(self.mode)
    }
    #[allow(dead_code)] // Retained for provider capability validation.
    pub fn validate_capabilities(
        &self,
        mut supported: impl FnMut(&Connection, &NamedTarget) -> bool,
    ) -> io::Result<()> {
        for (alias, route) in &self.routes {
            for target in route.preferred.iter().chain(route.saving.iter().flatten()) {
                let connection = self
                    .connections
                    .get(&target.connection)
                    .ok_or_else(|| invalid(format!("{alias}: unknown connection")))?;
                if !supported(connection, target) {
                    return Err(invalid(format!("{alias}: unsupported target capability")));
                }
            }
        }
        Ok(())
    }
    pub fn validate(&self) -> io::Result<()> {
        let safe = |s: &str| {
            !s.is_empty()
                && s.len() <= 128
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        };
        for (name, c) in &self.connections {
            if !safe(name)
                || c.profile.as_ref().is_some_and(|s| !safe(s))
                || (c.profile.is_some() && c.provider != ConnectionProvider::Meridian)
                || c.quota_group.as_ref().is_some_and(|s| !safe(s))
                || c.key_env.as_ref().is_some_and(|s| {
                    s.is_empty()
                        || !s.bytes().enumerate().all(|(i, b)| {
                            b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit())
                        })
                })
            {
                return Err(invalid("Invalid connection or environment variable name"));
            }
            if c.key_env.is_some()
                && !matches!(
                    c.provider,
                    ConnectionProvider::Ollama | ConnectionProvider::OpencodeGo
                )
            {
                return Err(invalid(
                    "Credential environment is only supported for cloud connections",
                ));
            }
        }
        for (name, route) in &self.routes {
            if !safe(name)
                || route.preferred.is_empty()
                || route.saving.as_ref().is_some_and(Vec::is_empty)
            {
                return Err(invalid("Invalid route or empty target list"));
            }
            let p = &route.policy;
            if [
                Some(p.five_hour),
                Some(p.weekly),
                Some(p.monthly),
                Some(p.budget),
                Some(p.intelligent_reserve),
                Some(p.saving_reserve),
                p.other,
            ]
            .into_iter()
            .flatten()
            .any(|v| !v.is_finite() || !(0.0..=100.0).contains(&v))
            {
                return Err(invalid("Invalid quota allowance or reserve"));
            }
            for list in std::iter::once(&route.preferred).chain(route.saving.iter()) {
                let mut seen = std::collections::HashSet::new();
                for t in list {
                    if !self.connections.contains_key(&t.connection)
                        || t.model.is_empty()
                        || t.model.len() > 256
                        || !t.model.bytes().all(|b| b.is_ascii_graphic())
                        || t.effort.as_ref().is_some_and(|e| {
                            e.is_empty() || !e.bytes().all(|b| b.is_ascii_graphic())
                        })
                        || !seen.insert((&t.connection, &t.model, &t.effort))
                    {
                        return Err(invalid(format!("{name}: invalid or duplicate target")));
                    }
                }
            }
        }
        for (name, alias) in &self.aliases {
            if name.is_empty()
                || name.len() > 128
                || !name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            {
                return Err(invalid(format!(
                    "Invalid alias {name:?}; use letters, digits, dot, hyphen or underscore"
                )));
            }
            if alias.primary.is_none() && alias.fallback.is_some() {
                return Err(invalid(format!("{name}: fallback requires a primary")));
            }
            for target in alias.primary.iter().chain(alias.fallback.iter()) {
                if target.model.is_empty()
                    || target.model.len() > 256
                    || !target.model.bytes().all(|b| b.is_ascii_graphic())
                    || (target.model == "auto" && target.provider != Provider::Meridian)
                {
                    return Err(invalid(format!(
                        "Invalid model for {name} ({})",
                        target.provider
                    )));
                }
            }
            if alias.primary.is_some() && alias.fallback == alias.primary {
                return Err(invalid(format!(
                    "{name}: primary and fallback are identical"
                )));
            }
        }
        Ok(())
    }
}

fn read_optional(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

// Compare and replace while holding a per-file lock shared by rproxy writers.
// Keep the temporary file on the same filesystem for atomic publication.
pub fn replace_if_unchanged(path: &Path, expected: Option<&[u8]>, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| invalid("Missing parent directory"))?;
    fs::create_dir_all(parent)?;
    let base = path.file_name().unwrap_or_default().to_string_lossy();
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(parent.join(format!(".{base}.rproxy-lock")))?;
    lock.lock()?;
    if read_optional(path)?.as_deref() != expected {
        return Err(io::Error::other(
            "File changed since it was read. Reopen it and try again.",
        ));
    }
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    if let Ok(meta) = path.metadata() {
        temp.as_file().set_permissions(meta.permissions())?;
    }
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    File::open(parent)?.sync_all()
}

pub struct Snapshot {
    pub settings: Settings,
    bytes: Option<Vec<u8>>,
    path: PathBuf,
}

impl Snapshot {
    pub fn read(path: PathBuf) -> io::Result<Self> {
        let bytes = read_optional(&path)?;
        let settings: Settings = match &bytes {
            Some(data) => serde_json::from_slice(data)
                .map_err(|e| invalid(format!("{}: {e}", path.display())))?,
            None => Settings::default(),
        };
        settings.validate()?;
        Ok(Self {
            path,
            settings,
            bytes,
        })
    }

    pub fn save(&self) -> io::Result<()> {
        self.settings.validate()?;
        let mut bytes = serde_json::to_vec_pretty(&self.settings)?;
        bytes.push(b'\n');
        replace_if_unchanged(&self.path, self.bytes.as_deref(), &bytes)
    }
}

pub fn load() -> io::Result<Settings> {
    Ok(Snapshot::read(path()?)?.settings)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fresh_settings_have_four_unmapped_aliases() {
        let value = serde_json::to_value(Settings::default()).unwrap();
        let aliases = value["aliases"].as_object().unwrap();
        assert_eq!(aliases.len(), 4);
        for name in ["ultra", "genius", "responsive", "efficient"] {
            assert!(aliases[name].get("primary").is_none_or(|v| v.is_null()));
            assert!(aliases[name].get("fallback").is_none_or(|v| v.is_null()));
        }
    }
    #[test]
    fn edits_validate_atomically_and_preserve_legacy_routes() {
        let mut settings: Settings = serde_json::from_str(r#"{"aliases":{"genius":{"primary":{"provider":"meridian","model":"auto"},"fallback":{"provider":"chatgpt","model":"gpt"}}}}"#).unwrap();
        settings.validate().unwrap();
        let legacy = settings.clone();
        assert_eq!(
            serde_json::from_str::<Settings>(&serde_json::to_string(&settings).unwrap()).unwrap(),
            legacy
        );
        assert_eq!(
            settings.aliases["genius"].transport(),
            Some("openai-responses")
        );
        let primary = settings.aliases["genius"].primary.clone();
        settings
            .set_alias("genius", TargetEdit::Keep, TargetEdit::Clear)
            .unwrap();
        assert_eq!(settings.aliases["genius"].primary, primary);
        settings
            .set_alias(
                "genius",
                TargetEdit::Keep,
                TargetEdit::Set(Target {
                    provider: Provider::Meridian,
                    model: "other".into(),
                }),
            )
            .unwrap();
        assert_eq!(settings.aliases["genius"].primary, primary);
        let before = settings.clone();
        assert!(
            settings
                .set_alias("genius", TargetEdit::Clear, TargetEdit::Keep)
                .is_err()
        );
        assert!(
            settings
                .set_alias("bad name", TargetEdit::Keep, TargetEdit::Keep)
                .is_err()
        );
        assert!(
            settings
                .set_alias(
                    "genius",
                    TargetEdit::Keep,
                    TargetEdit::Set(primary.clone().unwrap())
                )
                .is_err()
        );
        assert_eq!(settings, before);
        let added = settings.add_missing_defaults();
        assert!(added.contains(&("genius", false)));
        assert_eq!(settings.aliases["genius"].primary, primary);
        assert_eq!(settings.aliases["ultra"].transport(), None);
        let empty: Settings = serde_json::from_str(r#"{"aliases":{}}"#).unwrap();
        assert!(empty.aliases.is_empty());
        let null: Settings = serde_json::from_str(r#"{"aliases":{"x":{"primary":null}}}"#).unwrap();
        assert!(null.aliases["x"].primary.is_none());
    }
    #[test]
    fn concurrent_snapshots_preserve_winning_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let first = Snapshot::read(path.clone()).unwrap();
        let mut second = Snapshot::read(path.clone()).unwrap();
        second.settings.aliases.clear();
        first.save().unwrap();
        let bytes = fs::read(&path).unwrap();
        assert!(second.save().is_err());
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
    #[test]
    fn empty_settings_are_readable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, "{}").unwrap();
        assert_eq!(Snapshot::read(path).unwrap().settings.aliases.len(), 4);
    }
    #[test]
    fn validates_routes_and_detects_concurrent_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let s = Snapshot::read(path.clone()).unwrap();
        s.save().unwrap();
        assert!(s.save().is_err());
        let mut edit = Snapshot::read(path.clone()).unwrap();
        let alias = edit.settings.aliases.get_mut("genius").unwrap();
        alias.primary = Some(Target {
            provider: Provider::Meridian,
            model: "opus".into(),
        });
        alias.fallback = alias.primary.clone();
        assert!(edit.save().is_err());
        fs::write(&path, "broken").unwrap();
        assert!(Snapshot::read(path).is_err());
    }
    #[test]
    fn route_defaults_and_validation() {
        let mut settings: Settings = serde_json::from_str(r#"{"aliases":{},"connections":{"cloud":{"provider":"ollama-cloud"}},"routes":{"new":{"preferred":[{"connection":"cloud","model":"m"}]}}}"#).unwrap();
        assert!(settings.aliases.is_empty());
        assert_eq!(
            settings.connections["cloud"].key_env(),
            Some("OLLAMA_API_KEY")
        );
        assert!(!settings.connections["cloud"].allow_paid && !settings.routes["new"].allow_paid);
        assert_eq!(
            settings.routes["new"].targets(RouteMode::Saving),
            settings.routes["new"].preferred
        );
        assert_eq!(
            settings.effective_mode("new", Some(RouteMode::Pinned)),
            RouteMode::Pinned
        );
        assert!(settings.validate().is_ok());
        settings.routes.get_mut("new").unwrap().policy.weekly = f64::NAN;
        assert!(settings.validate().is_err());
        settings.routes.get_mut("new").unwrap().policy.weekly = 5.0;
        let route = settings.routes.get_mut("new").unwrap();
        route.preferred.push(route.preferred[0].clone());
        assert!(settings.validate().is_err());
    }
}
