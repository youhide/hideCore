//! `hidecore computers` (ADR 0045): the user's other computers, to build on and to build for.

use std::io::{self, IsTerminal, Write};

use clap::{ArgAction, Args, Subcommand};
use hidecore_client::peers::Client;
use hidecore_client::show::Size;
use hidecore_client::time::Time;
use hidecore_core::paths::Paths;
use hidecore_core::peers::{BuilderState, Id, Now, Page, Side};

use crate::machines::Line;

const WHAT: &str = "Your other computers can build for this one, or this one for them. To turn \
                    it on: hidecore computers on --for-others, to build for them, or \
                    --on-others, to build on them.";

#[derive(Args)]
#[group(required = true, multiple = true)]
pub struct Sides {
    /// This computer builds for your others.
    #[arg(long, action = ArgAction::SetTrue)]
    for_others: bool,
    /// This computer builds on your others.
    #[arg(long, action = ArgAction::SetTrue)]
    on_others: bool,
}

impl Sides {
    fn each(&self) -> impl Iterator<Item = Side> {
        let for_others = self.for_others.then_some(Side::ForOthers);
        let on_others = self.on_others.then_some(Side::OnOthers);
        for_others.into_iter().chain(on_others)
    }
}

#[derive(Clone, Copy, clap::ValueEnum)]
pub enum Reach {
    On,
    Off,
}

#[derive(Subcommand)]
pub enum ComputersCommand {
    /// Turns on building for your other computers, building on them, or both.
    On(Sides),
    /// Turns it off. The pairs are kept.
    Off(Sides),
    /// Pairs two of your computers. With an address, this one is to build on the one there;
    /// without, this one waits to be called.
    Pair { address: Option<String> },
    /// Takes a computer out of the list, and deletes what was built for it.
    Remove { name: String },
    /// Where builds go: a computer's name, or here.
    Use { name: String },
    /// Whether builds for a computer reach private networks.
    Network { name: String, reach: Reach },
    /// Deletes what the builds of your other computers keep here. The pairs are kept.
    Empty { name: Option<String> },
    /// Where a computer is called, instead of where it said it is. Without an address, that
    /// is forgotten.
    Address {
        name: String,
        address: Option<String>,
    },
    /// Gives this computer a new key. Every pair ends.
    NewKey {
        /// Do not ask first.
        #[arg(long)]
        yes: bool,
    },
}

pub fn run(command: Option<ComputersCommand>, paths: &Paths) -> io::Result<()> {
    let Some(command) = command else {
        say(&connect(paths)?.look()?);
        return Ok(());
    };
    if matches!(command, ComputersCommand::Pair { .. }) && !io::stdin().is_terminal() {
        return Err(io::Error::other(
            "Pairing asks whether both computers show the same digits: run it in a terminal.",
        ));
    }
    let mut client = connect(paths)?;
    match command {
        ComputersCommand::On(sides) => {
            for side in sides.each() {
                turn_on(&mut connect(paths)?, side)?;
            }
        }
        ComputersCommand::Off(sides) => {
            for side in sides.each() {
                client.turn_off(side)?;
                println!("{} is off.", title(side));
            }
        }
        ComputersCommand::Pair { address } => pair(paths, client, address)?,
        ComputersCommand::Remove { name } => {
            let id = find(&client.look()?, &name, Which::Any)?;
            client.remove(id)?;
            println!("{name} is removed.");
        }
        ComputersCommand::Use { name } => {
            let to = match name.as_str() {
                "here" => None,
                name => Some(find(&client.look()?, name, Which::Builder)?),
            };
            client.builds_go(to)?;
            println!("Builds go to {name}.");
        }
        ComputersCommand::Network { name, reach } => {
            let id = find(&client.look()?, &name, Which::Guest)?;
            let reach = matches!(reach, Reach::On);
            client.private_networks(id, reach)?;
            let now = if reach { "reach" } else { "do not reach" };
            println!("Builds for {name} {now} private networks.");
        }
        ComputersCommand::Empty { name } => {
            let now = client.look()?;
            let id = name
                .map(|name| find(&now, &name, Which::Guest))
                .transpose()?;
            client.empty(id)?;
            println!("Emptied.");
        }
        ComputersCommand::Address { name, address } => {
            let id = find(&client.look()?, &name, Which::Builder)?;
            client.address(id, address)?;
        }
        ComputersCommand::NewKey { yes } => {
            if !yes && !asked("Every paired computer has to be paired again. Go on?")? {
                println!("The key stays.");
                return Ok(());
            }
            client.new_key()?;
            println!("This computer has a new key. Pair your computers again.");
        }
    }
    Ok(())
}

fn connect(paths: &Paths) -> io::Result<Client> {
    Client::connect(paths)?
        .ok_or_else(|| io::Error::other("hideCore is not running: hidecore start"))
}

fn title(side: Side) -> &'static str {
    match side {
        Side::ForOthers => "Build for other computers",
        Side::OnOthers => "Build on other computers",
    }
}

fn turn_on(client: &mut Client, side: Side) -> io::Result<()> {
    if side == Side::ForOthers {
        println!(
            "The first time downloads BuildKit (about 114 MB), and this system may ask whether \
             hideCore may accept connections from the network."
        );
    }
    let mut line = Line::default();
    let on = client.turn_on(side, |progress| line.show(&progress));
    line.end();
    on?;
    println!("{} is on.", title(side));
    Ok(())
}

/// `123456` as `123 456`, which is easier to compare.
fn spaced(digits: &str) -> String {
    let (first, rest) = digits.split_at(digits.len() / 2);
    format!("{first} {rest}")
}

fn pair(paths: &Paths, mut client: Client, address: Option<String>) -> io::Result<()> {
    let side = match address {
        Some(_) => Side::OnOthers,
        None => Side::ForOthers,
    };
    let now = client.look()?;
    let is_on = match side {
        Side::ForOthers => now.for_others.on,
        Side::OnOthers => now.on_others.on,
    };
    if !is_on {
        let flag = match side {
            Side::ForOthers => "--for-others",
            Side::OnOthers => "--on-others",
        };
        return Err(io::Error::other(format!(
            "\"{}\" is off: hidecore computers on {flag}",
            title(side)
        )));
    }
    let mut client = connect(paths)?;
    client.pair(side)?;
    // What is still to be called, and whether it was.
    let mut to_call = address;
    let mut shown = false;
    loop {
        match client.next_page()? {
            Page::Waiting {
                addresses, failed, ..
            } => {
                if let Some(failed) = failed {
                    if side == Side::OnOthers {
                        return Err(io::Error::other(failed));
                    }
                    println!("{failed}");
                }
                if let Some(address) = to_call.take() {
                    client.call(address)?;
                } else if !std::mem::replace(&mut shown, true) {
                    println!(
                        "On the other computer: hidecore computers pair ADDRESS, with one of:"
                    );
                    for address in addresses {
                        println!("  {address}");
                    }
                    println!("Waiting for a call.");
                }
            }
            Page::Calling { address } => println!("Calling {address}."),
            Page::Digits { digits } => {
                println!("{}", spaced(&digits));
                let same = asked("The same on both?")?;
                client.answer(same)?;
                if !same {
                    return Err(io::Error::other("Not paired."));
                }
            }
            Page::WaitingForTheOther { .. } => println!("Waiting for the other one."),
            Page::Paired { name, .. } => {
                println!("Paired with {name}.");
                return Ok(());
            }
            Page::Closed { why } => return Err(io::Error::other(why)),
        }
    }
}

/// Only a typed yes counts.
fn asked(what: &str) -> io::Result<bool> {
    if !io::stdin().is_terminal() {
        println!("{what}\nThere is no terminal to ask in.");
        return Ok(false);
    }
    print!("{what} [y/N] ");
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(is_yes(&answer))
}

fn is_yes(answer: &str) -> bool {
    matches!(answer.trim(), "y" | "Y" | "yes")
}

/// Which list a name is looked for in.
#[derive(Clone, Copy, PartialEq)]
enum Which {
    Guest,
    Builder,
    Any,
}

/// The computer of that name, or whose id begins so.
fn find(now: &Now, what: &str, which: Which) -> io::Result<Id> {
    let guests = now
        .for_others
        .computers
        .iter()
        .map(|one| (&one.id, &one.name));
    let builders = now
        .on_others
        .computers
        .iter()
        .map(|one| (&one.id, &one.name));
    let mut all: Vec<(&Id, &String)> = Vec::new();
    if which != Which::Builder {
        all.extend(guests);
    }
    if which != Which::Guest {
        all.extend(builders);
    }
    // One that is paired both ways is one computer.
    all.sort_by_key(|(id, _)| id.to_string());
    all.dedup_by_key(|(id, _)| id.to_string());
    let mut found: Vec<&Id> = all
        .iter()
        .filter(|(_, name)| name.eq_ignore_ascii_case(what))
        .map(|(id, _)| *id)
        .collect();
    if found.is_empty() && what.len() >= 4 {
        let begins = what.to_ascii_lowercase();
        let by_id = all
            .iter()
            .filter(|(id, _)| id.to_string().starts_with(&begins));
        found = by_id.map(|(id, _)| *id).collect();
    }
    match found[..] {
        [id] => Ok(id.clone()),
        [] => Err(io::Error::other(format!(
            "no computer in the list is called {what}: hidecore computers"
        ))),
        ref more => {
            let ids: Vec<String> = more.iter().map(ToString::to_string).collect();
            Err(io::Error::other(format!(
                "more than one is called {what}, with the ids {}: say the first digits of one",
                ids.join(" and ")
            )))
        }
    }
}

fn short(id: &Id) -> String {
    id.to_string().chars().take(8).collect()
}

fn ago(seconds: u64) -> String {
    match seconds {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", seconds / 60),
        3600..86400 => format!("{} h ago", seconds / 3600),
        _ => format!("{} days ago", seconds / 86400),
    }
}

fn state(state: &BuilderState) -> String {
    match state {
        BuilderState::Unknown => "not asked yet".into(),
        BuilderState::Here => "there".into(),
        BuilderState::Building => "builds".into(),
        BuilderState::Away { why } => format!("away: {why}"),
        BuilderState::NotPaired => "no longer paired".into(),
    }
}

fn say(now: &Now) {
    let (mine, theirs) = (&now.for_others, &now.on_others);
    if let Some(note) = &now.note {
        println!("{note}");
    }
    let nobody = mine.computers.is_empty() && theirs.computers.is_empty();
    if !mine.on && !theirs.on && nobody {
        println!("{WHAT}");
        return;
    }
    let on = |on| if on { "on" } else { "off" };
    println!("{}: {}", title(Side::ForOthers), on(mine.on));
    if let Some(trouble) = &mine.trouble {
        println!("  {trouble}");
    }
    if !mine.addresses.is_empty() {
        println!("  Reached at {}", mine.addresses.join(", "));
    }
    let time = u64::try_from(Time::now().secs).unwrap_or_default();
    for one in &mine.computers {
        let mut said = vec![match (one.builds, one.from, one.last_here) {
            (true, Some(from), _) => format!("builds now, from {from}"),
            (true, None, _) => "builds now".into(),
            (false, _, Some(last)) => format!("last here {}", ago(time.saturating_sub(last))),
            (false, _, None) => "not here yet".into(),
        }];
        if one.private_networks {
            said.push("reaches private networks".into());
        }
        if let Some(size) = one.size {
            said.push(format!("keeps {}", Size(size)));
        }
        if let Some(trouble) = &one.trouble {
            said.push(trouble.clone());
        }
        println!("  {} ({}): {}", one.name, short(&one.id), said.join("; "));
    }
    println!("{}: {}", title(Side::OnOthers), on(theirs.on));
    if let Some(trouble) = &theirs.trouble {
        println!("  {trouble}");
    }
    for one in &theirs.computers {
        let goes = match theirs.builds_go.as_ref() == Some(&one.id) {
            true => ", builds go there",
            false => "",
        };
        println!(
            "  {} ({}): {}{goes}; at {}",
            one.name,
            short(&one.id),
            state(&one.state),
            one.at.join(", ")
        );
    }
}

#[cfg(test)]
mod tests {
    use hidecore_core::peers::Guest;

    use super::*;

    fn guest(id: &str, name: &str) -> Guest {
        Guest {
            id: Id::try_from(id.repeat(32 / id.len())).unwrap(),
            name: name.into(),
            private_networks: false,
            builds: false,
            from: None,
            last_here: None,
            size: None,
            trouble: None,
        }
    }

    #[test]
    fn a_computer_by_its_name_or_the_first_digits_of_its_id() {
        let mut now = Now::default();
        now.for_others.computers = vec![
            guest("1234", "desk"),
            guest("abcd", "laptop"),
            guest("ef01", "Laptop"),
        ];
        let id = |which: usize| now.for_others.computers[which].id.clone();
        assert_eq!(find(&now, "Desk", Which::Any).unwrap(), id(0));
        assert_eq!(find(&now, "abcd", Which::Guest).unwrap(), id(1));
        let two = find(&now, "laptop", Which::Any).unwrap_err().to_string();
        assert!(two.contains(&id(1).to_string()) && two.contains(&id(2).to_string()));
        assert!(find(&now, "desk", Which::Builder).is_err());
        assert!(find(&now, "other", Which::Any).is_err());
    }

    #[test]
    fn only_a_typed_yes() {
        for yes in ["y\n", "Y", "yes\n"] {
            assert!(is_yes(yes), "{yes:?}");
        }
        for no in ["", "\n", "n", "ye", "sure"] {
            assert!(!is_yes(no), "{no:?}");
        }
        assert_eq!(spaced("123456"), "123 456");
    }
}
