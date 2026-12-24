//! What `ssh` asks before it connects, and the user's answer (ADR 0039).

use std::fmt;

use zeroize::Zeroizing;

use crate::answer::shown;

/// The longest answer that `ssh` reads, without the end of its line.
pub const LONGEST: usize = 1022;
/// How much of a question is shown.
const MOST: usize = 2000;

/// One that waits for its answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    /// No other question of the connection has it, so an answer that comes late is given
    /// to none.
    pub id: u64,
    pub about: About,
    /// The same was asked just before.
    pub again: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum About {
    /// Whether an unknown server is the one that the user means.
    Key(Key),
    /// Something to type, in the words of `ssh` or of the server: a password, a passphrase,
    /// a code.
    Secret(String),
    /// A security key waits to be touched. Nothing is answered.
    Touch(String),
}

/// The key of a server that `ssh` does not know.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    /// As `ssh` calls it, which may be another one on the way.
    pub server: String,
    /// Such as `ED25519`.
    pub kind: String,
    pub fingerprint: String,
    /// What else `ssh` knows about it, such as another name that has the same key. Empty when
    /// it knows nothing.
    pub notes: String,
}

impl About {
    /// `None` for what hideCore does not let anybody answer: whatever else can be said yes to.
    /// `hint` is what `ssh` says of the kind of question.
    pub fn read(text: &str, hint: &str) -> Option<Self> {
        let words = || {
            let words: String = text.trim().chars().take(MOST).collect();
            shown(&words)
        };
        match hint {
            "" => {}
            "none" => return Some(Self::Touch(words())),
            _ => return None,
        }
        // The words of a server come after `(user@host)`.
        if text.starts_with('(') {
            return Some(Self::Secret(words()));
        }
        if let Some(key) = Key::read(text) {
            return Some(Self::Key(key));
        }
        let is_yes_or_no = text.contains("(yes/no") || text.starts_with("Please type 'yes'");
        (!is_yes_or_no).then(|| Self::Secret(words()))
    }
}

impl Key {
    fn read(text: &str) -> Option<Self> {
        let rest = text.strip_prefix("The authenticity of host '")?;
        let (server, rest) = rest.split_once("' can't be established.")?;
        let (before, question) = rest.rsplit_once('\n')?;
        let asks = question.trim_end();
        if !(asks.ends_with("(yes/no)?") || asks.ends_with("(yes/no/[fingerprint])?")) {
            return None;
        }
        let mut lines = before
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty());
        let (kind, fingerprint) = lines.next()?.split_once(" key fingerprint is")?;
        let fingerprint = fingerprint.trim_start_matches([':', ' ']);
        let fingerprint = fingerprint.trim_end_matches('.');
        if !fingerprint.starts_with("SHA256:") {
            return None;
        }
        let notes: Vec<_> = lines
            .filter(|line| *line != "This key is not known by any other names.")
            .collect();
        Some(Self {
            server: shown(server),
            kind: shown(kind),
            fingerprint: shown(fingerprint),
            notes: shown(&notes.join("\n")),
        })
    }
}

/// What the user answers. It is in memory once, and is wiped there.
pub struct Answer(#[cfg_attr(windows, allow(dead_code))] Zeroizing<Vec<u8>>);

impl Answer {
    /// That the server with that key is the right one.
    pub fn yes() -> Self {
        Self::typed("yes")
    }

    /// What was typed, as far as `ssh` reads it.
    pub fn typed(text: &str) -> Self {
        let line = text.split(['\n', '\r', '\0']).next().unwrap_or_default();
        let line = &line.as_bytes()[..line.len().min(LONGEST)];
        Self(Zeroizing::new(line.to_vec()))
    }

    #[cfg(unix)]
    pub(super) fn bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for Answer {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("Answer(…)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UNKNOWN: &str = "The authenticity of host 'nas ([192.0.2.7]:22)' can't be established.\n\
         ED25519 key fingerprint is SHA256:abc/def+1.\n\
         This host key is known by the following other names/addresses:\n    \
         ~/.ssh/known_hosts:3: old-nas\n\
         Are you sure you want to continue connecting (yes/no/[fingerprint])? ";

    #[test]
    fn the_key_of_an_unknown_server_is_read() {
        let Some(About::Key(key)) = About::read(UNKNOWN, "") else {
            panic!("another question");
        };
        assert_eq!(key.server, "nas ([192.0.2.7]:22)");
        assert_eq!(key.kind, "ED25519");
        assert_eq!(key.fingerprint, "SHA256:abc/def+1");
        assert!(key.notes.ends_with("~/.ssh/known_hosts:3: old-nas"));
        let nothing = UNKNOWN.replace(
            "This host key is known by the following other names/addresses:\n    \
             ~/.ssh/known_hosts:3: old-nas",
            "This key is not known by any other names.",
        );
        let Some(About::Key(new)) = About::read(&nothing, "") else {
            panic!("another question");
        };
        assert_eq!(new.notes, "");
        // As newer ones write it.
        let newer = UNKNOWN.replace("fingerprint is ", "fingerprint is: ");
        assert_eq!(About::read(&newer, ""), Some(About::Key(key)));
    }

    #[test]
    fn nothing_else_is_said_yes_to() {
        for (text, hint) in [
            // The key of a known name is not that of its address.
            (
                "Warning: the ED25519 host key for 'nas' differs from the key for the IP address \
                 '192.0.2.7'\nAre you sure you want to continue connecting (yes/no)? ",
                "",
            ),
            ("Please type 'yes', 'no' or the fingerprint: ", ""),
            ("Accept updated hostkeys? (yes/no): ", ""),
            ("Add key /home/ana/.ssh/id (ana) to agent?", "confirm"),
            (&UNKNOWN.replace("SHA256:abc/def+1", "none"), ""),
        ] {
            assert_eq!(About::read(text, hint), None, "{text}");
        }
    }

    #[test]
    fn the_words_of_a_server_stay_words() {
        // A server that asks as `ssh` does for a key gets no button that says yes.
        let asks = format!("(ana@nas) {UNKNOWN}");
        assert!(matches!(About::read(&asks, ""), Some(About::Secret(_))));
        let asks = "(ana@nas) Code\u{202e}:\u{1b}[2J ";
        let Some(About::Secret(words)) = About::read(asks, "") else {
            panic!("another question");
        };
        assert!(!words.contains(['\u{202e}', '\u{1b}']), "{words}");
        let long = About::read(&"x".repeat(5000), "");
        assert_eq!(long, Some(About::Secret("x".repeat(MOST))));
        let touch = "Confirm user presence for key ED25519-SK SHA256:x";
        assert_eq!(
            About::read(touch, "none"),
            Some(About::Touch(touch.to_owned()))
        );
    }

    #[test]
    fn an_answer_is_one_line_and_shows_nowhere() {
        assert_eq!(&**Answer::typed("a b\nc").0, b"a b");
        assert_eq!(Answer::typed(&"x".repeat(5000)).0.len(), LONGEST);
        assert!(!format!("{:?}", Answer::typed("secret")).contains("secret"));
    }
}
