//! Shared by the daemon and the independent menu bar crate. Never pass a
//! setting, provider diagnostic or arbitrary CLI string straight to the display.
#[path = "reasons.rs"]
pub(crate) mod reasons;

pub fn tier(name: &str) -> &str {
    match name {
        "genius" | "smart" | "responsive" | "efficient" | "ultra" => name,
        _ => "Custom route",
    }
}

pub fn provider(name: &str) -> &str {
    match name {
        "meridian" | "claude" | "chatgpt" | "opencode-go" | "ollama-cloud" | "openrouter" => name,
        _ => "Unknown provider",
    }
}

pub fn reason(name: &str) -> &str {
    if reasons::ROUTE_REASONS.contains(&name) {
        name
    } else {
        "Reason unavailable"
    }
}

pub fn window(name: &str) -> &str {
    match name {
        "five_hour" | "weekly" | "weekly_family" | "monthly" | "budget" | "key_limit"
        | "session" | "rolling" | "balance" => name,
        _ => "unknown",
    }
}

fn digits(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && s.bytes().all(|c| c.is_ascii_digit())
}

fn version(s: &str) -> bool {
    let parts = s.split(['.', '-']);
    parts.clone().count() <= 3 && parts.into_iter().all(|s| digits(s, 2))
}

fn claude(s: &str) -> bool {
    let base = match s.rsplit_once('-') {
        Some((base, date)) if date.len() == 8 && digits(date, 8) => base,
        _ => s,
    };
    ["opus", "haiku", "sonnet"].iter().any(|family| {
        base.strip_prefix(family)
            .and_then(|s| s.strip_prefix('-'))
            .is_some_and(version)
            || base
                .strip_suffix(family)
                .and_then(|s| s.strip_suffix('-'))
                .is_some_and(version)
    })
}

pub fn model(id: &str) -> &str {
    if matches!(id, "auto" | "opus" | "sonnet" | "haiku" | "fable")
        || (id.len() <= 64
            && (id
                .strip_prefix("anthropic/")
                .unwrap_or(id)
                .strip_prefix("claude-")
                .is_some_and(claude)
                || id
                    .strip_prefix("openai/")
                    .unwrap_or(id)
                    .strip_prefix("gpt-")
                    .is_some_and(|s| {
                        version(match s.rsplit_once('-') {
                            Some((v, "sol" | "astra" | "terra" | "mini" | "codex")) => v,
                            _ => s,
                        })
                    })))
    {
        id
    } else {
        "Private model"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_whole_public_models() {
        for id in [
            "claude-4-10-opus-20260202",
            "anthropic/claude-sonnet-5-6",
            "gpt-6.2-sol",
            "openai/gpt-6",
        ] {
            assert_eq!(model(id), id);
        }
        for id in [
            "gpt-",
            "gpt-1..1",
            "openai/claude-5-opus",
            "claude-opus-4-123",
            "gpt-12/home",
            "gpt-6\x1b[m",
            "foo@org",
            "/Users/name/file",
        ] {
            assert_eq!(model(id), "Private model");
        }
    }
}
