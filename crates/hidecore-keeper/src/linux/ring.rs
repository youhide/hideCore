//! The user's keyring, over D-Bus (`org.freedesktop.secrets`). It is never asked to
//! unlock: that would put a question on the screen.

use std::io;
use std::time::Duration;

use futures_lite::future::or;
use oo7::XDG_SCHEMA_ATTRIBUTE;
use oo7::dbus::{Item, Service};

const LABEL: &str = "hideCore: the key of this computer";
const SCHEMA: &str = "io.github.youhide.hidecore.Computers";
const PATIENCE: Duration = Duration::from_secs(5);

/// What a keyring has of ours.
pub(super) enum Reading {
    /// No keyring, or none that a new key could go to.
    Absent,
    Locked,
    /// Open, and nothing of ours in it.
    Nothing,
    Kept(Vec<u8>),
}

pub(super) trait Ring: Send + Sync {
    /// An error where one is there and does not say.
    fn read(&self) -> io::Result<Reading>;
    fn write(&self, whole: &[u8]) -> io::Result<()>;
}

pub(super) struct Secrets;

impl Ring for Secrets {
    fn read(&self) -> io::Result<Reading> {
        within(look())
    }

    fn write(&self, whole: &[u8]) -> io::Result<()> {
        within(put(whole))
    }
}

fn within<T>(work: impl Future<Output = io::Result<T>>) -> io::Result<T> {
    async_io::block_on(or(work, async {
        async_io::Timer::after(PATIENCE).await;
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "The keyring did not answer.",
        ))
    }))
}

fn attributes() -> [(&'static str, &'static str); 2] {
    [("application", "hidecore"), (XDG_SCHEMA_ATTRIBUTE, SCHEMA)]
}

fn says(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("The keyring says: {error}"))
}

/// `None` where there is no keyring to speak to.
async fn service() -> io::Result<Option<Service>> {
    match Service::new().await {
        Ok(service) => Ok(Some(service)),
        Err(error) => {
            let text = error.to_string();
            // No bus at all, or nobody on it who keeps secrets.
            let nobody = matches!(&error, oo7::dbus::Error::ZBus(_))
                && std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none()
                && !std::env::var_os("XDG_RUNTIME_DIR")
                    .is_some_and(|folder| std::path::Path::new(&folder).join("bus").exists());
            if nobody || text.contains("ServiceUnknown") || text.contains("NameHasNoOwner") {
                Ok(None)
            } else {
                Err(says(text))
            }
        }
    }
}

/// Ours, in whichever keyring.
async fn ours(service: &Service) -> io::Result<Option<Item>> {
    for keyring in service.collections().await.map_err(says)? {
        let found = keyring.search_items(&attributes()).await.map_err(says)?;
        if let Some(item) = found.into_iter().next() {
            return Ok(Some(item));
        }
    }
    Ok(None)
}

async fn look() -> io::Result<Reading> {
    let Some(service) = service().await? else {
        return Ok(Reading::Absent);
    };
    if let Some(item) = ours(&service).await? {
        if item.is_locked().await.map_err(says)? {
            return Ok(Reading::Locked);
        }
        let secret = item.secret().await.map_err(says)?;
        return Ok(Reading::Kept(secret.as_bytes().to_vec()));
    }
    let keyring = service.with_alias(Service::DEFAULT_COLLECTION).await;
    match keyring.map_err(says)? {
        None => Ok(Reading::Absent),
        // A locked one does not always show what it has.
        Some(keyring) if keyring.is_locked().await.map_err(says)? => Ok(Reading::Locked),
        Some(_) => Ok(Reading::Nothing),
    }
}

async fn put(whole: &[u8]) -> io::Result<()> {
    let locked = || io::Error::other(crate::Missing::Locked.to_string());
    let gone = || io::Error::other("No keyring answers.");
    let service = service().await?.ok_or_else(gone)?;
    if let Some(item) = ours(&service).await? {
        if item.is_locked().await.map_err(says)? {
            return Err(locked());
        }
        return item.set_secret(whole).await.map_err(says);
    }
    let keyring = service.with_alias(Service::DEFAULT_COLLECTION).await;
    let keyring = keyring.map_err(says)?.ok_or_else(gone)?;
    // Asked just before: putting into a locked one would make it ask the user.
    if keyring.is_locked().await.map_err(says)? {
        return Err(locked());
    }
    let attributes = attributes();
    let new = keyring.create_item(LABEL, &attributes, whole, true, None);
    new.await.map(drop).map_err(says)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes into the keyring of whoever runs it, so it is not run by itself. In a session
    /// bus of its own, with a keyring of its own, it harms nothing.
    #[test]
    #[ignore = "writes into a real keyring"]
    fn a_real_keyring() {
        assert!(matches!(Secrets.read().unwrap(), Reading::Nothing));
        for text in [&b"first"[..], b"second"] {
            Secrets.write(text).unwrap();
            assert!(matches!(Secrets.read().unwrap(), Reading::Kept(kept) if kept == text));
        }
        within(async {
            let service = service().await?.unwrap();
            let item = ours(&service).await?.unwrap();
            item.delete(None).await.map_err(says)
        })
        .unwrap();
        assert!(matches!(Secrets.read().unwrap(), Reading::Nothing));
    }

    /// For a session bus whose keyring was locked, and one without any keyring.
    #[test]
    #[ignore = "asks a real keyring, whose state KEYRING_STATE names"]
    fn a_real_keyring_in_a_state() {
        let state = std::env::var("KEYRING_STATE").unwrap();
        let reading = Secrets.read().unwrap();
        match state.as_str() {
            "locked" => assert!(matches!(reading, Reading::Locked)),
            "absent" => assert!(matches!(reading, Reading::Absent)),
            _ => panic!("locked or absent"),
        }
    }
}
