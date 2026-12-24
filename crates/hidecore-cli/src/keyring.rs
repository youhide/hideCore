//! Keeps Docker's registry passwords in the desktop's keyring, on Linux.
//!
//! Docker keeps them with a program that its configuration names, `docker-credential-NAME`,
//! or that it finds by itself. This is such a program: `hidecore`, called by one of
//! [`NAMES`]. It takes what Docker's own program for the keyring wrote, and the other way
//! round, but it needs no library of the system's, and a keyring that is not there or stays
//! locked is one without passwords: images that are public need none.

use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use futures_lite::future::or;
use oo7::XDG_SCHEMA_ATTRIBUTE;
use oo7::dbus::{Collection, Error, Item, Service};
use serde_json::{Value, json};

/// The name that Docker looks for by itself where its configuration has none.
pub const DETECTED: &str = "docker-credential-secretservice";

/// The names that Docker may call it by. The second is what Docker Desktop leaves in
/// Docker's configuration.
pub const NAMES: [&str; 2] = [DETECTED, "docker-credential-desktop"];

/// By these Docker's own program finds what it kept.
const LABEL: &str = "Docker Credentials";
const SCHEMA: &str = "io.docker.Credentials";

/// Docker knows these by their words.
const NOT_FOUND: &str = "credentials not found in native keychain";
const NO_SERVER: &str = "no credentials server URL";
const NO_USER: &str = "no credentials username";

const NO_KEYRING: &str = "no keyring is open here to keep the password in. Log in from the \
    desktop, or take \"credsStore\" out of Docker's config.json to keep passwords in that file";

/// How long the user may take to unlock the keyring.
const PATIENCE: Duration = Duration::from_secs(60);
/// How long Docker waits for that without a word. The keyring's question may be where the user
/// does not see it: KDE's opens behind the terminal.
const SILENCE: Duration = Duration::from_secs(3);
/// How long the keyring may take to say how it is.
const GLANCE: Duration = Duration::from_secs(5);

/// Whether the user's keyring is there and unlocked.
pub fn is_open() -> bool {
    let look = async {
        let service = Service::new().await?;
        match service.with_alias(Service::DEFAULT_COLLECTION).await? {
            Some(keyring) => Ok(!keyring.is_locked().await?),
            None => Ok(false),
        }
    };
    within(GLANCE, look).unwrap_or(false)
}

/// Answers Docker, if it is Docker that calls this program.
pub fn answer() -> Option<ExitCode> {
    let mut args = std::env::args_os();
    let name = args.next()?;
    let name = Path::new(&name).file_name()?.to_str()?;
    if !NAMES.contains(&name) {
        return None;
    }
    let said = answer_to(args.next().as_deref(), io::stdin().lock());
    let (text, code) = match said {
        Ok(text) => (text, ExitCode::SUCCESS),
        // Docker reads also what went wrong from the output.
        Err(text) => (text + "\n", ExitCode::FAILURE),
    };
    let written = io::stdout().lock().write_all(text.as_bytes());
    Some(written.map_or(ExitCode::FAILURE, |()| code))
}

fn answer_to(action: Option<&OsStr>, mut input: impl Read) -> Result<String, String> {
    let mut read = || {
        let mut text = String::new();
        input.read_to_string(&mut text).map_err(|e| e.to_string())?;
        Ok::<_, String>(text)
    };
    match action.and_then(OsStr::to_str) {
        Some("store") => {
            let login = Login::from_docker(&read()?)?;
            within(PATIENCE, store(&login)).map_err(|error| match error {
                Failure::NoKeyring | Failure::Locked => NO_KEYRING.to_owned(),
                error => error.to_string(),
            })?;
            Ok(String::new())
        }
        Some("get") => {
            let server = server(&read()?)?;
            let found = or_none(within(PATIENCE, get(&server)));
            let found = found.ok_or(NOT_FOUND)?;
            Ok(format!("{}\n", found.for_docker()))
        }
        Some("erase") => {
            let server = server(&read()?)?;
            match within(PATIENCE, erase(&server)) {
                Ok(()) | Err(Failure::NoKeyring) => Ok(String::new()),
                // It may still be there, and Docker says so.
                Err(error) => Err(error.to_string()),
            }
        }
        Some("list") => {
            let logins = or_none(within(PATIENCE, list()));
            Ok(format!("{}\n", Value::Object(logins)))
        }
        Some("version" | "--version" | "-v") => Ok(format!(
            "{DETECTED} (hideCore) {}\n",
            env!("CARGO_PKG_VERSION")
        )),
        _ => Err(format!("Usage: {DETECTED} <store|get|erase|list|version>")),
    }
}

fn server(input: &str) -> Result<String, String> {
    match input.trim() {
        "" => Err(NO_SERVER.to_owned()),
        server => Ok(server.to_owned()),
    }
}

/// What Docker logs in to a registry with.
struct Login {
    server: String,
    user: String,
    secret: String,
}

impl Login {
    fn from_docker(text: &str) -> Result<Self, String> {
        let login: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
        let text = |name: &str| login[name].as_str().unwrap_or_default().to_owned();
        let login = Self {
            server: text("ServerURL"),
            user: text("Username"),
            secret: text("Secret"),
        };
        if login.server.is_empty() {
            return Err(NO_SERVER.to_owned());
        }
        if login.user.is_empty() {
            return Err(NO_USER.to_owned());
        }
        Ok(login)
    }

    fn for_docker(&self) -> Value {
        json!({ "ServerURL": self.server, "Username": self.user, "Secret": self.secret })
    }
}

#[derive(Debug)]
enum Failure {
    /// There is none, or nobody who could be asked for one.
    NoKeyring,
    /// The user did not unlock it, or nothing is there that could ask them.
    Locked,
    Other(Error),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoKeyring => f.write_str("there is no keyring"),
            Self::Locked => f.write_str("the keyring is locked"),
            Self::Other(error) => write!(f, "the keyring says: {error}"),
        }
    }
}

/// Waits for the user to unlock the keyring, and tells them that Docker does.
async fn unlocked(unlock: impl Future<Output = Result<(), Error>>) -> Result<(), Failure> {
    let tell = async {
        async_io::Timer::after(SILENCE).await;
        eprintln!(
            "Docker waits for you to unlock the keyring. The question may be behind another window."
        );
        std::future::pending().await
    };
    // Whatever it says to that, such as that it has no window to ask in: it is locked.
    or(unlock, tell).await.map_err(|_| Failure::Locked)
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        match error {
            Error::Dismissed => Self::Locked,
            error => Self::Other(error),
        }
    }
}

fn within<T>(
    limit: Duration,
    work: impl Future<Output = Result<T, Failure>>,
) -> Result<T, Failure> {
    async_io::block_on(or(work, async {
        async_io::Timer::after(limit).await;
        Err(Failure::Locked)
    }))
}

/// No keyring has no passwords. Nor has one that does not open or is broken, which the user
/// is told, on the way that Docker does not read: a failure would stop every `docker pull`.
fn or_none<T: Default>(answer: Result<T, Failure>) -> T {
    answer.unwrap_or_else(|failure| {
        if !matches!(failure, Failure::NoKeyring) {
            eprintln!("Docker goes on without the keyring's passwords: {failure}.");
        }
        T::default()
    })
}

async fn service() -> Result<Service, Failure> {
    // No session, or none with a keyring.
    Service::new().await.map_err(|_| Failure::NoKeyring)
}

/// The keyrings, the one that new passwords go to first.
async fn keyrings(service: &Service) -> Result<Vec<Collection>, Failure> {
    let mut keyrings = Vec::new();
    keyrings.extend(service.with_alias(Service::DEFAULT_COLLECTION).await?);
    for keyring in service.collections().await? {
        if keyrings.iter().all(|one| one.path() != keyring.path()) {
            keyrings.push(keyring);
        }
    }
    Ok(keyrings)
}

/// What Docker keeps, unlocked, for one registry or for all.
async fn kept(service: &Service, server: Option<&str>) -> Result<Vec<Item>, Failure> {
    let mut wanted = vec![("docker_cli", "1"), (XDG_SCHEMA_ATTRIBUTE, SCHEMA)];
    wanted.extend(server.map(|server| ("server", server)));
    let mut kept = Vec::new();
    for keyring in keyrings(service).await? {
        for item in keyring.search_items(&wanted).await? {
            if item.is_locked().await? {
                unlocked(item.unlock(None)).await?;
            }
            kept.push(item);
        }
    }
    Ok(kept)
}

async fn get(server: &str) -> Result<Option<Login>, Failure> {
    for item in kept(&service().await?, Some(server)).await? {
        let secret = item.secret().await?;
        let secret = String::from_utf8_lossy(secret.as_bytes()).into_owned();
        if secret.is_empty() {
            continue;
        }
        let user = item.attributes().await?.remove("username");
        return Ok(Some(Login {
            server: server.to_owned(),
            user: user.unwrap_or_default(),
            secret,
        }));
    }
    Ok(None)
}

async fn store(login: &Login) -> Result<(), Failure> {
    let service = service().await?;
    let keyring = service.with_alias(Service::DEFAULT_COLLECTION).await?;
    let keyring = keyring.ok_or(Failure::NoKeyring)?;
    if keyring.is_locked().await? {
        unlocked(keyring.unlock(None)).await?;
    }
    let label = format!("Registry credentials for {}", login.server);
    let attributes = [
        ("label", LABEL),
        ("server", &login.server),
        ("username", &login.user),
        ("docker_cli", "1"),
        (XDG_SCHEMA_ATTRIBUTE, SCHEMA),
    ];
    let secret = login.secret.as_str();
    let new = keyring.create_item(&label, &attributes, secret, true, None);
    let new = new.await?;
    // Docker has one login for a registry: the last one.
    for item in kept(&service, Some(&login.server)).await? {
        if item.path() != new.path() {
            item.delete(None).await?;
        }
    }
    Ok(())
}

async fn erase(server: &str) -> Result<(), Failure> {
    for item in kept(&service().await?, Some(server)).await? {
        item.delete(None).await?;
    }
    Ok(())
}

/// The registries, and who the user is there.
async fn list() -> Result<serde_json::Map<String, Value>, Failure> {
    let mut logins = serde_json::Map::new();
    for item in kept(&service().await?, None).await? {
        let mut attributes = item.attributes().await?;
        if let Some(server) = attributes.remove("server") {
            let user = attributes.remove("username").unwrap_or_default();
            // The first is the one that `get` has.
            logins.entry(server).or_insert(user.into());
        }
    }
    Ok(logins)
}
