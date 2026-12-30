//! Two computers become a pair: both show the same six digits, and both users say
//! that they match (ADR 0045, 3).
//!
//! Who stands in between has a connection to each of the two, with a key of its own in each, and
//! wants both to show the same. So the digits are made of both keys, of what is particular to
//! the connection and of a random number from each side; and the one that is called is bound to its number
//! before it sees the caller's, by a hash. After that nobody can look for numbers that fit: there
//! is one try in a million. It is a [`Turn`] at both computers, so who fails is counted and
//! seen, also when it breaks off as soon as it knows.

use std::future::Future;
use std::time::Duration;

use ring::digest::{Context, SHA256};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::timeout;

use crate::Error;
use crate::key::PublicKey;
use crate::page::{Page, Turn};
use crate::tls::{For, Secured};

const EXPORT: &[u8] = b"EXPORTER-hidecore-pairing";
const BOUND: &[u8] = b"hidecore pairing 1: bound";
const DIGITS: &[u8] = b"hidecore pairing 1: digits";

/// For each message that no user has to think about.
pub const QUICK: Duration = Duration::from_secs(10);
/// For both users to look at the digits.
pub const THINK: Duration = Duration::from_secs(120);
/// For the other to read a no, and to go first.
const LEAVE: Duration = Duration::from_secs(2);

const NO: u8 = 0;
const YES: u8 = 1;

type Number = [u8; 32];

/// What a computer says about itself, once both users have said yes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct About {
    /// As its user calls it.
    pub name: String,
    /// Where it can be called: addresses, and its name in the local network.
    pub at: Vec<String>,
}

impl About {
    const MOST: usize = 4096;
    const LONGEST_NAME: usize = 64;
    const PLACES: usize = 16;

    /// What another computer says is shown and kept: it has limits, and nothing in it
    /// that does something to a terminal.
    fn is_sound(&self) -> bool {
        fn plain(text: &str, most: usize) -> bool {
            !text.is_empty() && text.chars().count() <= most && !text.chars().any(odd)
        }
        plain(&self.name, Self::LONGEST_NAME)
            && self.at.len() <= Self::PLACES
            && self.at.iter().all(|place| {
                let known = |c: char| c.is_ascii_alphanumeric() || "-._:".contains(c);
                plain(place, 253) && !place.starts_with('-') && place.chars().all(known)
            })
    }
}

/// Control characters, and those that turn the direction of a text around.
fn odd(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

/// Who is paired now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paired {
    pub key: PublicKey,
    pub about: About,
}

/// The six digits, as they are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Digits(u32);

impl std::fmt::Display for Digits {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{:03} {:03}", self.0 / 1000, self.0 % 1000)
    }
}

/// What both sides know before the first number.
#[derive(Clone, Copy)]
struct Ground {
    sender: PublicKey,
    builder: PublicKey,
    exported: Number,
}

impl Ground {
    fn hash(&self, label: &[u8], numbers: &[&Number]) -> Number {
        let mut hash = Context::new(&SHA256);
        // Each part has a fixed length, but for the label, of which none begins another.
        hash.update(label);
        hash.update(&self.sender.to_der());
        hash.update(&self.builder.to_der());
        hash.update(&self.exported);
        for number in numbers {
            hash.update(*number);
        }
        hash.finish()
            .as_ref()
            .try_into()
            .expect("SHA-256 has 32 bytes")
    }

    fn digits(&self, senders: &Number, builders: &Number) -> Digits {
        let hash = self.hash(DIGITS, &[senders, builders]);
        let head = u64::from_be_bytes(*hash.first_chunk().expect("it has 32 bytes"));
        Digits((head % 1_000_000) as u32)
    }
}

fn random() -> Result<Number, Error> {
    let mut number = [0; 32];
    SystemRandom::new()
        .fill(&mut number)
        .map_err(|_| std::io::Error::other("the system gave no random number"))?;
    Ok(number)
}

async fn take(io: &mut (impl AsyncRead + Unpin)) -> Result<Number, Error> {
    let mut number = [0; 32];
    timeout(QUICK, io.read_exact(&mut number)).await??;
    Ok(number)
}

async fn give(io: &mut (impl AsyncWrite + Unpin), bytes: &[u8]) -> Result<(), Error> {
    timeout(QUICK, async {
        io.write_all(bytes).await?;
        io.flush().await
    })
    .await??;
    Ok(())
}

/// A pairing whose digits are there, and wait for both users.
#[derive(Debug)]
pub struct Pairing<Io> {
    io: Io,
    other: PublicKey,
    digits: Digits,
    turn: Turn,
}

impl<Io: AsyncRead + AsyncWrite + Secured + Unpin> Pairing<Io> {
    /// The side that was called, whose own key is `own`. It takes its turn at its `page` when the
    /// caller has shown its number: nothing of the digits is known by then.
    pub async fn called(mut io: Io, own: PublicKey, page: &Page) -> Result<Self, Error> {
        let other = other(&io)?;
        let ground = Ground {
            sender: other,
            builder: own,
            exported: exported(&io)?,
        };
        let ours = random()?;
        give(&mut io, &ground.hash(BOUND, &[&ours])).await?;
        let theirs = take(&mut io).await?;
        let turn = page.turn()?;
        give(&mut io, &ours).await?;
        let digits = ground.digits(&theirs, &ours);
        Ok(Self {
            io,
            other,
            digits,
            turn,
        })
    }

    /// The side that calls. It takes its turn before it shows its number, for the other knows the
    /// digits first.
    pub async fn calling(mut io: Io, own: PublicKey, page: &Page) -> Result<Self, Error> {
        let other = other(&io)?;
        let ground = Ground {
            sender: own,
            builder: other,
            exported: exported(&io)?,
        };
        let bound = take(&mut io).await?;
        let ours = random()?;
        let turn = page.turn()?;
        give(&mut io, &ours).await?;
        let theirs = take(&mut io).await.map_err(|_| Error::BrokeOff)?;
        if ground.hash(BOUND, &[&theirs]) != bound {
            return Err(Error::BrokeOff);
        }
        let digits = ground.digits(&ours, &theirs);
        Ok(Self {
            io,
            other,
            digits,
            turn,
        })
    }

    pub fn digits(&self) -> Digits {
        self.digits
    }

    /// Waits for both users, and has `keep` write down who it is. `ours` is what this one says. That
    /// the page was closed is a no, also after a yes. With an error nothing was kept, whatever
    /// was said.
    pub async fn decide<Kept>(
        self,
        ours: impl Future<Output = bool>,
        about: &About,
        keep: impl FnOnce(Paired) -> Result<Kept, Error>,
    ) -> Result<Kept, Error> {
        let Self {
            io, other, turn, ..
        } = self;
        let mut deciding = Deciding { io, other };
        let paired = tokio::select! {
            biased;
            () = turn.ended() => None,
            paired = timeout(THINK, deciding.decided(ours, about)) => Some(paired?),
        };
        let paired = match paired {
            Some(Err(Error::WeSaidNo)) => {
                deciding.leave().await;
                return Err(Error::WeSaidNo);
            }
            Some(paired) => paired?,
            None => {
                let _ = deciding.answer(false).await;
                deciding.leave().await;
                return Err(Error::NotNow);
            }
        };
        if !turn.is_on() {
            return Err(Error::NotNow);
        }
        let kept = keep(paired)?;
        turn.paired();
        Ok(kept)
    }
}

struct Deciding<Io> {
    io: Io,
    other: PublicKey,
}

impl<Io: AsyncRead + AsyncWrite + Unpin> Deciding<Io> {
    async fn decided(
        &mut self,
        ours: impl Future<Output = bool>,
        about: &About,
    ) -> Result<Paired, Error> {
        let mut ours = std::pin::pin!(ours);
        let mut theirs = [NO];
        // Whichever comes first. The other's no, or its end, need not wait for this user.
        let came = tokio::select! {
            yes = &mut ours => {
                self.answer(yes).await?;
                false
            }
            came = self.io.read_exact(&mut theirs) => {
                came?;
                said_yes(theirs[0])?;
                true
            }
        };
        if came {
            // While this user thinks the other may still take its yes back, or leave.
            let mut more = [YES];
            tokio::select! {
                yes = &mut ours => self.answer(yes).await?,
                came = self.io.read_exact(&mut more) => {
                    came?;
                    said_yes(more[0])?;
                    return Err(Error::Unexpected);
                }
            }
        } else {
            self.io.read_exact(&mut theirs).await?;
            said_yes(theirs[0])?;
        }
        timeout(QUICK, self.acquainted(about)).await?
    }

    async fn answer(&mut self, yes: bool) -> Result<(), Error> {
        give(&mut self.io, &[if yes { YES } else { NO }]).await?;
        if yes { Ok(()) } else { Err(Error::WeSaidNo) }
    }

    /// Goes after a no, once the other has read it. A connection that is closed with something unread
    /// in it is reset, and on Windows that takes the no away from the other, whose yes was on its way.
    async fn leave(&mut self) {
        let _ = timeout(LEAVE, async {
            self.io.shutdown().await?;
            tokio::io::copy(&mut self.io, &mut tokio::io::sink()).await
        })
        .await;
    }

    /// Both said yes. Each says who it is, which also tells the other that its yes came.
    async fn acquainted(&mut self, about: &About) -> Result<Paired, Error> {
        let ours = serde_json::to_vec(about).map_err(std::io::Error::other)?;
        let length = u16::try_from(ours.len()).ok().filter(|_| about.is_sound());
        let length = length.filter(|length| usize::from(*length) <= About::MOST);
        let length =
            length.ok_or_else(|| std::io::Error::other("this computer's name is no name"))?;
        give(&mut self.io, &[&length.to_be_bytes()[..], &ours].concat()).await?;

        let length = usize::from(self.io.read_u16().await?);
        if length > About::MOST {
            return Err(Error::Unexpected);
        }
        let mut theirs = vec![0; length];
        self.io.read_exact(&mut theirs).await?;
        let theirs: About = serde_json::from_slice(&theirs).map_err(|_| Error::Unexpected)?;
        if !theirs.is_sound() {
            return Err(Error::Unexpected);
        }
        // What was sent has to be on its way before the connection goes.
        let _ = self.io.shutdown().await;
        Ok(Paired {
            key: self.other,
            about: theirs,
        })
    }
}

fn said_yes(answer: u8) -> Result<(), Error> {
    match answer {
        YES => Ok(()),
        NO => Err(Error::TheySaidNo),
        _ => Err(Error::Unexpected),
    }
}

fn other(io: &impl Secured) -> Result<PublicKey, Error> {
    io.other()
        .filter(|_| io.is_for(For::Pairing))
        .ok_or(Error::Unexpected)
}

fn exported(io: &impl Secured) -> Result<Number, Error> {
    io.exported(EXPORT)
        .map_err(|error| std::io::Error::other(error).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key::{InMemory, Key};

    fn ground() -> Ground {
        Ground {
            sender: InMemory::new().unwrap().0.public(),
            builder: InMemory::new().unwrap().0.public(),
            exported: [7; 32],
        }
    }

    #[test]
    fn everything_changes_the_digits() {
        // One in a million is the same by chance, so the whole hash is compared.
        let ground = ground();
        let of = |ground: &Ground, a: u8, b: u8| ground.hash(DIGITS, &[&[a; 32], &[b; 32]]);
        let first = of(&ground, 1, 2);
        assert_eq!(first, of(&ground, 1, 2));
        let turned = Ground {
            sender: ground.builder,
            builder: ground.sender,
            ..ground
        };
        let elsewhere = Ground {
            exported: [8; 32],
            ..ground
        };
        let others = [
            of(&ground, 1, 3),
            of(&ground, 3, 2),
            of(&ground, 2, 1),
            of(&turned, 1, 2),
            of(&elsewhere, 1, 2),
            ground.hash(BOUND, &[&[1; 32], &[2; 32]]),
        ];
        assert!(!others.contains(&first));
    }

    #[test]
    fn digits_are_six_with_their_zeros() {
        assert_eq!(Digits(42).to_string(), "000 042");
        assert_eq!(Digits(999_999).to_string(), "999 999");
    }

    #[test]
    fn digits_are_spread_evenly() {
        let ground = ground();
        let mut tenths = [0; 10];
        for n in 0..10_000u32 {
            let mut number = [0; 32];
            number[..4].copy_from_slice(&n.to_be_bytes());
            tenths[ground.digits(&number, &[0; 32]).0 as usize / 100_000] += 1;
        }
        assert!(tenths.iter().all(|n| (850..1150).contains(n)), "{tenths:?}");
    }

    #[test]
    fn what_another_says_of_itself_has_limits() {
        let about = |name: &str, at: &[&str]| About {
            name: name.into(),
            at: at.iter().map(ToString::to_string).collect(),
        };
        assert!(about("Ana's desk 🖥", &["10.0.0.5", "pc.local", "fe80::1"]).is_sound());
        for name in [
            "",
            "a\nb",
            "\u{1b}[31mred",
            "gnp\u{202e}.exe",
            &"a".repeat(65),
        ] {
            assert!(!about(name, &[]).is_sound(), "{name:?}");
        }
        for at in ["", "-oProxyCommand=x", "pc.local/x", "pc local", "ana@pc"] {
            assert!(!about("pc", &[at]).is_sound(), "{at:?}");
        }
        assert!(!about("pc", &["a"; 17]).is_sound());
    }
}
