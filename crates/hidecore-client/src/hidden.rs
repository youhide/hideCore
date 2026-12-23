//! What a build was given, left out of what is said about it: BuildKit writes the values of
//! arguments into the names of its steps and into its errors, and some are secrets.

use std::borrow::Cow;
use std::collections::BTreeMap;

const MARK: &str = "•••";

/// A value this short is in many a word, and is hidden only from an error.
const SHORT: usize = 4;

/// The words in a name that say that its value is a secret.
const SECRET: [&str; 12] = [
    "apikey",
    "auth",
    "credential",
    "credentials",
    "creds",
    "key",
    "pass",
    "passwd",
    "password",
    "pwd",
    "secret",
    "token",
];

/// Whether an argument of this name and value looks like a secret.
pub fn is_secret(name: &str, value: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let mut words = name.split(['_', '-', '.']);
    words.any(|word| SECRET.contains(&word))
        || SECRET
            .iter()
            .any(|end| end.len() > 4 && name.ends_with(end))
        || is_key(value)
}

/// Whether it looks like what a computer made up: long, with letters and digits, and no
/// name of an image or an address without a password in it.
fn is_key(value: &str) -> bool {
    let has = |what: fn(&char) -> bool| value.chars().any(|c| what(&c));
    let plain = value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "_-+/=.".contains(c));
    let is_long = value.len() >= 20 && plain;
    // `https://me:password@example.com`
    let has_login = value
        .split_once("://")
        .and_then(|(_, rest)| rest.split('/').next())
        .is_some_and(|host| host.contains('@'));
    has_login || (is_long && has(char::is_ascii_digit) && has(char::is_ascii_alphabetic))
}

/// The values to leave out.
#[derive(Clone, Default)]
pub struct Hidden(Vec<String>);

impl Hidden {
    /// Those that look like secrets, for output, which would be hard to read without the
    /// others.
    pub fn secrets(arguments: &BTreeMap<String, String>) -> Self {
        let secrets = arguments.iter();
        let secrets = secrets.filter(|(name, value)| is_secret(name, value));
        Self::of(secrets.map(|(_, value)| value))
    }

    /// All but the shortest, and those too that look like secrets: for an error.
    pub fn all(arguments: &BTreeMap<String, String>) -> Self {
        let all = arguments.iter();
        let all = all.filter(|(name, value)| value.len() >= SHORT || is_secret(name, value));
        Self::of(all.map(|(_, value)| value))
    }

    fn of<'a>(values: impl Iterator<Item = &'a String>) -> Self {
        let mut hidden: Vec<String> = Vec::new();
        for value in values {
            // Of several lines, each is said by itself. And an error quotes them.
            let quoted = value.escape_debug().to_string();
            let lines = value.lines().map(str::trim);
            let parts = lines.chain([value.trim(), &quoted]);
            hidden.extend(parts.filter(|part| !part.is_empty()).map(str::to_owned));
        }
        // One may be the beginning of another.
        hidden.sort_by_key(|value| std::cmp::Reverse(value.len()));
        hidden.dedup();
        Self(hidden)
    }

    pub fn hide<'a>(&self, text: &'a str) -> Cow<'a, str> {
        let mut text = Cow::Borrowed(text);
        for value in &self.0 {
            if text.contains(value.as_str()) {
                text = Cow::Owned(text.replace(value.as_str(), MARK));
            }
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_known_by_their_name_or_their_looks() {
        for name in ["API_TOKEN", "npm_token", "GITHUBTOKEN", "DB_PASS", "ApiKey"] {
            assert!(is_secret(name, "x"), "{name}");
        }
        for (name, value) in [
            ("A", "ghp_16C7e42F292c6912E7710c838347Ae178B4a"),
            ("INDEX", "https://ana:pw@pypi.example.com/simple"),
        ] {
            assert!(is_secret(name, value), "{value}");
        }
        for (name, value) in [
            ("NODE_ENV", "production"),
            (
                "BASE",
                "public.ecr.aws/docker/library/golang:1.27-alpine3.22",
            ),
            ("AUTHOR", "ana"),
            ("MONKEY", "yes"),
            ("MIRROR", "https://mirror.example.com/@scope/a1b2c3d4"),
        ] {
            assert!(!is_secret(name, value), "{name}");
        }
    }

    #[test]
    fn values_are_left_out() {
        let arguments: BTreeMap<_, _> = [
            ("TOKEN", "abc"),
            ("LONG_TOKEN", "abcdef"),
            ("MODE", "release"),
            ("N", "2"),
            ("KEY", "-----BEGIN\nMIIE\"x"),
        ]
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .into();
        let secrets = Hidden::secrets(&arguments);
        assert_eq!(
            secrets.hide("RUN 2 abcdef abc release"),
            "RUN 2 ••• ••• release"
        );
        assert_eq!(secrets.hide("MIIE\"x"), "•••");
        let quoted = r#"process "sh -c -----BEGIN\nMIIE\"x" failed"#;
        assert_eq!(secrets.hide(quoted), r#"process "sh -c •••" failed"#);
        assert_eq!(Hidden::all(&arguments).hide("release 2"), "••• 2");
        assert_eq!(Hidden::default().hide("abc"), "abc");
    }
}
