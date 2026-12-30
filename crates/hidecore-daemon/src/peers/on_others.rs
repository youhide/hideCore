//! The sender's side (ADR 0045, 6). For now it is only the list: the ways to the builders,
//! Docker's contexts and where builds go come next.

use hidecore_core::peers::{Builder, BuilderState};
use hidecore_peers::pairs::List;

/// What a request of the sender's side that is not there yet is answered.
pub const NOT_YET: &str = "this hideCore cannot send builds to other computers yet";

/// The computers that build for this one.
pub fn computers(list: &List) -> Vec<Builder> {
    let one = |builder: &hidecore_peers::pairs::Builder| Builder {
        id: super::id(&builder.key),
        name: builder.name.clone(),
        context: context(&builder.name),
        state: BuilderState::Unknown,
        at: builder.at.clone(),
        address_is_given: false,
    };
    list.builders.iter().map(one).collect()
}

/// A name that `docker --context` takes, made of the computer's.
fn context(name: &str) -> String {
    let plain = |c: char| {
        if c.is_ascii_alphanumeric() || "_.+-".contains(c) {
            c.to_ascii_lowercase()
        } else {
            '-'
        }
    };
    let name: String = name.chars().map(plain).collect();
    let name = name.trim_matches(|c| !char::is_ascii_alphanumeric(&c));
    match name {
        "" => "computer".into(),
        name => name.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_for_docker() {
        assert_eq!(context("Desk PC"), "desk-pc");
        assert_eq!(context("\u{1f5a5} pc!"), "pc");
        assert_eq!(context("!!"), "computer");
    }
}
