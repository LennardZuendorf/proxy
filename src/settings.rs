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

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub aliases: BTreeMap<String, Alias>,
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
    fn validate(&self) -> io::Result<()> {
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
}
