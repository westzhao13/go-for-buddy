use std::{cmp::Reverse, fmt, sync::OnceLock};

use regex::Regex;
use url::form_urlencoded::byte_serialize;

static BEARER: OnceLock<Regex> = OnceLock::new();
static AUTHORIZATION: OnceLock<Regex> = OnceLock::new();
static CREDENTIAL_FIELD: OnceLock<Regex> = OnceLock::new();
static JWT: OnceLock<Regex> = OnceLock::new();
static EMAIL: OnceLock<Regex> = OnceLock::new();
static WORKSPACE_ID: OnceLock<Regex> = OnceLock::new();
static SESSION_ID: OnceLock<Regex> = OnceLock::new();
static API_KEY: OnceLock<Regex> = OnceLock::new();

/// Owns the caller-provided secrets used by [`crate::logging::LogFile`].
///
/// The list is explicit at construction, so a logger cannot silently choose an
/// empty secret set. This type never reads the environment or a credential
/// store; the shell must pass every current credential and provider key.
#[derive(Clone)]
pub struct Redactor {
    known_secrets: Vec<String>,
}

impl fmt::Debug for Redactor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Redactor")
            .field("known_secrets", &"<redacted>")
            .finish()
    }
}

impl Redactor {
    pub fn new<I, S>(known_secrets: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            known_secrets: known_secrets.into_iter().map(Into::into).collect(),
        }
    }

    pub fn redact(&self, text: &str) -> String {
        redact(text, &self.known_secrets)
    }
}

/// Redacts caller-known secrets and common credential-shaped values.
///
/// This function is deliberately pure: it never reads the environment or a
/// credential store. Callers must pass every secret that may appear in text.
pub fn redact(text: &str, known_secrets: &[String]) -> String {
    let mut output = text.to_string();
    let mut secrets: Vec<&str> = known_secrets
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|secret| secret.chars().count() >= 8)
        .collect();
    secrets.sort_by_key(|secret| Reverse(secret.chars().count()));

    for secret in secrets {
        output = output.replace(secret, "<redacted>");
        let encoded: String = byte_serialize(secret.as_bytes()).collect();
        if encoded != secret {
            output = output.replace(&encoded, "<redacted>");
        }
    }

    output = authorization()
        .replace_all(&output, |captures: &regex::Captures<'_>| {
            match captures.name("scheme") {
                Some(scheme) => format!("{}{} <redacted>", &captures["prefix"], scheme.as_str()),
                None => format!("{}<redacted>", &captures["prefix"]),
            }
        })
        .into_owned();
    output = bearer()
        .replace_all(&output, "Bearer <redacted>")
        .into_owned();
    output = credential_field()
        .replace_all(&output, |captures: &regex::Captures<'_>| {
            let value = captures.get(2).map(|value| value.as_str()).unwrap_or("");
            let credential_like = value.chars().count() >= 12
                && value
                    .chars()
                    .any(|character| character.is_ascii_alphabetic());
            if credential_like {
                format!("{}=<redacted>", &captures[1])
            } else {
                captures[0].to_string()
            }
        })
        .into_owned();
    output = jwt().replace_all(&output, "<jwt>$2").into_owned();
    output = email().replace_all(&output, "<email>").into_owned();
    output = workspace_id()
        .replace_all(&output, "<workspace>")
        .into_owned();
    output = session_id().replace_all(&output, "<session>").into_owned();
    api_key().replace_all(&output, "sk-<redacted>").into_owned()
}

fn bearer() -> &'static Regex {
    BEARER.get_or_init(|| {
        Regex::new(r#"(?i)\bBearer\s+[^\s",}]+"#).expect("bearer pattern must compile")
    })
}

fn authorization() -> &'static Regex {
    AUTHORIZATION.get_or_init(|| {
        Regex::new(
            r#"(?i)\b(?P<prefix>authorization\s*[:=]\s*)(?:(?P<scheme>[a-z][a-z0-9_-]*)\s+)?[^\s",}]+"#,
        )
        .expect("authorization pattern must compile")
    })
}

fn credential_field() -> &'static Regex {
    CREDENTIAL_FIELD.get_or_init(|| {
        Regex::new(
            r#"(?i)\b(OPENCODE_GO_API_KEY|clientAPIKey|(?:x-)?api[_-]?key|access[_-]?token|refresh[_-]?token|id[_-]?token|auth[_-]?token|password|passwd|secret|token|set-cookie|cookie)\s*[:=]\s*([^\s",}]+)"#,
        )
        .expect("credential field pattern must compile")
    })
}

fn jwt() -> &'static Regex {
    JWT.get_or_init(|| {
        Regex::new(
            r"\b(eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,})([^A-Za-z0-9_-]|$)",
        )
        .expect("jwt pattern must compile")
    })
}

fn email() -> &'static Regex {
    EMAIL.get_or_init(|| {
        Regex::new(r"(?i)\b[A-Z0-9._%+-]+@[A-Z0-9.-]+\.[A-Z]{2,}\b")
            .expect("email pattern must compile")
    })
}

fn workspace_id() -> &'static Regex {
    WORKSPACE_ID
        .get_or_init(|| Regex::new(r"\bwrk_[A-Za-z0-9]+").expect("workspace pattern must compile"))
}

fn session_id() -> &'static Regex {
    SESSION_ID
        .get_or_init(|| Regex::new(r"\bses_[A-Fa-f0-9]{8,}").expect("session pattern must compile"))
}

fn api_key() -> &'static Regex {
    API_KEY.get_or_init(|| {
        Regex::new(r"\bsk-[A-Za-z0-9_-]{8,}").expect("api key pattern must compile")
    })
}
