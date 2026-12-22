//! What a machine asks of the host (ADR 0023, 7): to run a command, which is off
//! until the host's user turns it on for that machine, and to open a web address.
//!
//! All of it is said by a program in a machine. Which machine that is it does not
//! say: the agent knows by the way it came.

use serde::{Deserialize, Serialize};

use crate::machine::Terminal;

/// How many addresses a machine may open in a minute.
pub const ADDRESSES_A_MINUTE: usize = 5;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Ask {
    /// Answered with [`Answer::Done`] once it runs. From then on the connection
    /// carries [`crate::machine::Piece`]s.
    Run {
        /// The program and its arguments. Empty: the user's shell.
        command: Vec<String>,
        folder: Option<String>,
        terminal: Option<Terminal>,
    },
    Open {
        address: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Answer {
    Done,
    /// In words for whoever asked.
    Refused {
        message: String,
    },
}

/// Checks that `text` is the address of a web page and nothing else, whatever a
/// program makes of it that it is given to. Returns it as it may be passed on.
///
/// It is stricter than a browser, which mends what it is given: what reads
/// differently to two programs is no address here.
pub fn web_address(text: &str) -> Result<String, String> {
    const LONGEST: usize = 8 * 1024;
    let refuse = |why: &str| Err(format!("not a web address that can be opened: {why}"));
    if text.len() > LONGEST {
        return refuse("it is too long");
    }
    let Some((scheme, rest)) = text.split_once("://") else {
        return refuse("it does not begin with http:// or https://");
    };
    let scheme = match scheme.to_ascii_lowercase() {
        scheme if scheme == "http" || scheme == "https" => scheme,
        _ => return refuse("it does not begin with http:// or https://"),
    };
    if rest
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return refuse("it has spaces, control characters or backslashes");
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (host, way) = rest.split_at(end);
    // Without a user in front, which only hides where it leads.
    let fits = |c: char| c.is_ascii_alphanumeric() || "-._:[]".contains(c);
    if host.is_empty() || !host.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '[') {
        return refuse("it has no host");
    }
    if !host.chars().all(fits) {
        return refuse("its host has other characters than one can have");
    }
    let mut address = format!("{scheme}://{host}");
    for byte in way.bytes() {
        if byte.is_ascii_graphic() && !b"\"<>^`{|}".contains(&byte) {
            address.push(char::from(byte));
        } else {
            address.push_str(&format!("%{byte:02X}"));
        }
    }
    Ok(address)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_addresses() {
        for good in [
            "https://github.com/login/device",
            "http://localhost:3000",
            "http://127.0.0.1:8085/?code=a%20b&state=x'y#top",
            "https://[::1]:8443/",
            "https://example.com?q=--version",
        ] {
            assert_eq!(web_address(good).as_deref(), Ok(good));
        }
        assert_eq!(
            web_address("HTTPS://example.com/São?q={a|b}").unwrap(),
            "https://example.com/S%C3%A3o?q=%7Ba%7Cb%7D"
        );
    }

    #[test]
    fn nothing_else_is_one() {
        for bad in [
            "",
            "-a",
            "--args",
            "-a Calculator https://example.com",
            " https://example.com",
            "example.com",
            "//example.com",
            "https:example.com",
            "https:/example.com",
            "https://",
            "https:///etc/passwd",
            "https://?q",
            // Other schemes, also dressed up as one that is allowed.
            "file:///etc/passwd",
            "FILE://localhost/etc/passwd",
            "javascript:alert(1)//https://example.com",
            "ssh://host",
            "vscode://file/etc/passwd",
            "x-apple.systempreferences://com.apple",
            "http+unix://%2Ftmp%2Fsocket/x",
            "https\0://example.com",
            // What one program drops and the next one reads.
            "https://example.com\n-a\nCalculator",
            "https://exam\tple.com",
            "https://example.com/\u{7f}",
            "https://example.com/\u{85}",
            "https://example.com/\u{2028}x",
            "https://example.com/a b",
            "https:\\\\example.com",
            "https://example.com\\@evil.example",
            "https://good.example@evil.example/",
            "https://good.example%2F@evil.example/",
            "https://-oProxyCommand=x/",
            "https://.example.com",
            "https://exämple.com",
            "https://$(id).example.com",
        ] {
            assert!(web_address(bad).is_err(), "{bad:?}");
        }
        let long = format!("https://example.com/{}", "a".repeat(9000));
        assert!(web_address(&long).is_err());
    }
}
