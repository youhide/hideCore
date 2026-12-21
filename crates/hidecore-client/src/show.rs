//! How clients say things: sizes, ages, states and ports in words, and the
//! order and filter of a list. Kept here, away from any window, to be tested
//! and to read the same everywhere.

use std::cmp::Ordering;
use std::fmt;

use crate::model::{Container, ContainerState, Health, Port};

/// Bytes, as Docker writes them.
pub struct Size(pub u64);

impl fmt::Display for Size {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const UNITS: [&str; 4] = ["kB", "MB", "GB", "TB"];
        if self.0 < 1000 {
            return write!(f, "{} B", self.0);
        }
        let mut size = self.0 as f64 / 1000.0;
        let mut unit = 0;
        while size >= 999.5 && unit + 1 < UNITS.len() {
            size /= 1000.0;
            unit += 1;
        }
        let decimals = usize::from(size < 99.95);
        write!(f, "{size:.decimals$} {}", UNITS[unit])
    }
}

/// How long ago something was, in its largest unit: `3 minutes ago`.
pub fn ago(then: i64, now: i64) -> String {
    const UNITS: [(i64, &str); 6] = [
        (365 * 86_400, "year"),
        (30 * 86_400, "month"),
        (7 * 86_400, "week"),
        (86_400, "day"),
        (3600, "hour"),
        (60, "minute"),
    ];
    let seconds = now - then;
    match UNITS.iter().find(|(length, _)| seconds >= *length) {
        Some((length, unit)) => {
            let number = seconds / length;
            let plural = if number == 1 { "" } else { "s" };
            format!("{number} {unit}{plural} ago")
        }
        None => "just now".to_owned(),
    }
}

/// How good a state is, for its color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mood {
    Good,
    /// Neither: stopped on purpose, for example.
    Quiet,
    /// On its way somewhere, or on hold.
    Waiting,
    Bad,
}

/// A container's state in a word or two, and its mood.
pub fn state(container: &Container) -> (String, Mood) {
    let text = |text: &str, mood| (text.to_owned(), mood);
    match (container.state, container.health) {
        (ContainerState::Running, None) => text("Running", Mood::Good),
        (ContainerState::Running, Some(Health::Healthy)) => text("Healthy", Mood::Good),
        (ContainerState::Running, Some(Health::Starting)) => text("Starting", Mood::Waiting),
        (ContainerState::Running, Some(Health::Unhealthy)) => text("Unhealthy", Mood::Bad),
        (ContainerState::Paused, _) => text("Paused", Mood::Waiting),
        (ContainerState::Restarting, _) => text("Restarting", Mood::Waiting),
        (ContainerState::Created, _) => text("Created", Mood::Quiet),
        (ContainerState::Dead, _) => text("Dead", Mood::Bad),
        (ContainerState::Exited, _) => match container.exit_code {
            // 137 and 143: killed or asked to end, as `docker stop` does.
            None | Some(0 | 137 | 143) => text("Stopped", Mood::Quiet),
            Some(code) => (format!("Failed ({code})"), Mood::Bad),
        },
    }
}

/// An image's name without its registry, which says little and comes first.
pub fn image(name: &str) -> &str {
    match name.split_once('/') {
        Some((registry, rest)) if registry.contains(['.', ':']) || registry == "localhost" => rest,
        _ => name
            .get(..19)
            .filter(|_| name.starts_with("sha256:"))
            .unwrap_or(name),
    }
}

/// A port and where it is reached: `8080 → 80`, or `53/udp` when it is not
/// published.
pub fn port(port: &Port) -> String {
    let protocol = match port.protocol.as_str() {
        "tcp" => String::new(),
        other => format!("/{other}"),
    };
    match port.host {
        Some(host) => format!("{host} → {}{protocol}", port.container),
        None => format!("{}{protocol}", port.container),
    }
}

/// The published ports, the ones a list has room for.
pub fn published(container: &Container) -> String {
    let ports: Vec<_> = container
        .ports
        .iter()
        .filter(|port| port.host.is_some())
        .map(port)
        .collect();
    ports.join(", ")
}

/// A column to order containers by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerColumn {
    Name,
    Image,
    State,
    Ports,
    Created,
}

/// The containers `filter` finds, in the order of `column`.
pub fn containers(
    all: &[Container],
    filter: &str,
    column: ContainerColumn,
    descending: bool,
) -> Vec<Container> {
    let mut shown: Vec<_> = all
        .iter()
        .filter(|one| finds(filter, &searched(one)))
        .cloned()
        .collect();
    let host = |one: &Container| one.ports.iter().filter_map(|port| port.host).min();
    sort(
        &mut shown,
        descending,
        |one, other| match column {
            ContainerColumn::Name => Ordering::Equal,
            ContainerColumn::Image => natural(&one.image, &other.image),
            ContainerColumn::State => one.state.cmp(&other.state),
            // Those without a published port last.
            ContainerColumn::Ports => {
                (host(one).is_none(), host(one)).cmp(&(host(other).is_none(), host(other)))
            }
            // The newest first.
            ContainerColumn::Created => other.created.cmp(&one.created),
        },
        |one, other| natural(&one.name, &other.name),
    );
    shown
}

/// What a search looks into.
fn searched(container: &Container) -> [String; 5] {
    [
        container.name.clone(),
        container.image.clone(),
        container.project().unwrap_or_default().to_owned(),
        published(container),
        state(container).0,
    ]
}

/// Whether every word of `filter` is somewhere in `texts`.
pub fn finds(filter: &str, texts: &[String]) -> bool {
    filter.split_whitespace().all(|word| {
        let word = word.to_lowercase();
        texts.iter().any(|text| text.to_lowercase().contains(&word))
    })
}

/// Sorts by `by`, turned around when `descending`, and equals by `then`,
/// which is never turned around.
pub fn sort<T>(
    list: &mut [T],
    descending: bool,
    by: impl Fn(&T, &T) -> Ordering,
    then: impl Fn(&T, &T) -> Ordering,
) {
    // A list by its name alone has nothing else to turn around.
    let only_then = list
        .windows(2)
        .all(|pair| by(&pair[0], &pair[1]) == Ordering::Equal);
    list.sort_by(|one, other| {
        let order = by(one, other);
        if only_then {
            let order = then(one, other);
            if descending { order.reverse() } else { order }
        } else if descending {
            order.reverse().then_with(|| then(one, other))
        } else {
            order.then_with(|| then(one, other))
        }
    });
}

/// The order a person expects: `web-2` before `web-10`, capitals ignored.
pub fn natural(one: &str, other: &str) -> Ordering {
    let (mut a, mut b) = (one.chars().peekable(), other.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return one.cmp(other),
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let number = |chars: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut digits = String::new();
                    while let Some(digit) = chars.next_if(char::is_ascii_digit) {
                        if !(digits.is_empty() && digit == '0') {
                            digits.push(digit);
                        }
                    }
                    (digits.len(), digits)
                };
                let order = number(&mut a).cmp(&number(&mut b));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(x), Some(y)) => {
                let order = x.to_lowercase().cmp(y.to_lowercase());
                if order != Ordering::Equal {
                    return order;
                }
                a.next();
                b.next();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn sizes_read_as_docker_s() {
        for (bytes, text) in [
            (0, "0 B"),
            (999, "999 B"),
            (1_000, "1.0 kB"),
            (99_960, "100 kB"),
            (999_600, "1.0 MB"),
            (1_234_567_890, "1.2 GB"),
        ] {
            assert_eq!(Size(bytes).to_string(), text);
        }
    }

    #[test]
    fn ages_in_their_largest_unit() {
        let day = 86_400;
        for (seconds, text) in [
            (-5, "just now"),
            (59, "just now"),
            (60, "1 minute ago"),
            (7199, "1 hour ago"),
            (3 * day, "3 days ago"),
            (15 * day, "2 weeks ago"),
            (400 * day, "1 year ago"),
        ] {
            assert_eq!(ago(1_000_000_000 - seconds, 1_000_000_000), text);
        }
    }

    #[test]
    fn images_without_their_registry() {
        assert_eq!(image("ghcr.io/me/app:1"), "me/app:1");
        assert_eq!(image("localhost:5000/app"), "app");
        assert_eq!(image("me/app"), "me/app");
        assert_eq!(image("redis:8"), "redis:8");
        assert_eq!(image("sha256:0123456789abcdef"), "sha256:0123456789ab");
    }

    #[test]
    fn numbers_in_names_count_as_numbers() {
        let mut names = ["web-10", "Web-2", "web-2b", "api", "web-02", "web"];
        names.sort_by(|one, other| natural(one, other));
        assert_eq!(names, ["api", "web", "Web-2", "web-02", "web-2b", "web-10"]);
    }

    fn container(name: &str, state: &str, status: &str, port: Option<u16>) -> Container {
        Container::read(&json!({
            "Names": [format!("/{name}")], "Image": "img", "State": state, "Status": status,
            "Ports": port.map(|port| vec![json!({
                "PrivatePort": 80, "PublicPort": port, "Type": "tcp",
            })]),
        }))
    }

    #[test]
    fn states_in_words() {
        let words = |state: &str, status: &str| super::state(&container("x", state, status, None));
        assert_eq!(
            words("running", "Up 1 hour"),
            ("Running".into(), Mood::Good)
        );
        assert_eq!(
            words("running", "Up 1 hour (unhealthy)"),
            ("Unhealthy".into(), Mood::Bad)
        );
        assert_eq!(
            words("exited", "Exited (0) 1 hour ago"),
            ("Stopped".into(), Mood::Quiet)
        );
        assert_eq!(
            words("exited", "Exited (1) 1 hour ago"),
            ("Failed (1)".into(), Mood::Bad)
        );
    }

    #[test]
    fn containers_found_and_in_order() {
        let all = [
            container("web-10", "running", "Up 1 hour", Some(8080)),
            container("web-2", "exited", "Exited (1) 1 hour ago", None),
            container("db", "running", "Up 1 hour", Some(5432)),
        ];
        let names = |filter: &str, column, descending| -> Vec<String> {
            containers(&all, filter, column, descending)
                .into_iter()
                .map(|one| one.name)
                .collect()
        };
        use ContainerColumn::*;
        assert_eq!(names("", Name, false), ["db", "web-2", "web-10"]);
        assert_eq!(names("", Name, true), ["web-10", "web-2", "db"]);
        assert_eq!(names("", State, false), ["db", "web-10", "web-2"]);
        assert_eq!(names("", State, true), ["web-2", "db", "web-10"]);
        assert_eq!(names("", Ports, false), ["db", "web-10", "web-2"]);
        assert_eq!(names("WEB running", Name, false), ["web-10"]);
        assert_eq!(names("8080", Name, false), ["web-10"]);
        assert!(names("nothing", Name, false).is_empty());
    }
}
