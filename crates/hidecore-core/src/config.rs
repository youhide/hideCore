//! `config.toml`: what the user can set, and every default in one place.
//!
//! An empty file is a valid configuration. Unknown keys are errors, so a typo
//! never silently does nothing; only those that a newer hideCore knows, which
//! used the data before, are passed over and named (ADR 0022). Values that depend on the machine (how many
//! CPUs, how much memory) stay `None` here and are resolved by the daemon,
//! which knows the host.

use std::collections::BTreeMap;
use std::fmt;
use std::net::IpAddr;
use std::path::{Component, Path};
use std::str::FromStr;
use std::time::Duration;

use crate::data::Newest;
use crate::paths::Paths;
use crate::peers;
use serde::{Deserialize, Deserializer};
use toml::Spanned;
use toml::de::{DeTable, DeValue};

/// What the daemon ends with when the file is wrong, `EX_CONFIG` of `sysexits.h`: to start
/// it again is of no use before the user has changed the file.
pub const WRONG_EXIT: u8 = 78;

/// Every setting, by its place in the file. What is below one belongs to it.
pub const SETTINGS: [&str; 40] = [
    "vm.cpus",
    "vm.memory",
    "vm.disk",
    "vm.rosetta",
    "idle.freeze",
    "idle.after",
    "shares.paths",
    "hybrid.projects",
    "domains.enabled",
    "domains.port",
    "domains.https.certificate",
    "domains.https.key",
    "domains.https.port",
    "certificates.from_computer",
    "machines.shares",
    "machines.sleep",
    "kubernetes.enabled",
    "kubernetes.port",
    "usb.enabled",
    "usb.given",
    "desktop.windows",
    "desktop.without_limits",
    "updates.check",
    "notifications.containers",
    "notifications.disk",
    "notifications.engine",
    "notifications.updates",
    "notifications.tasks",
    "notifications.sound",
    "app.terminal",
    "app.theme",
    "app.login",
    "app.menu_bar",
    "builds.for_others",
    "builds.on_others",
    "builds.port",
    "builds.address",
    "builds.processors",
    "builds.memory",
    "builds.disk",
];

/// The whole configuration file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub vm: VmConfig,
    pub idle: IdleConfig,
    pub shares: SharesConfig,
    pub hybrid: HybridConfig,
    pub domains: DomainsConfig,
    pub certificates: CertificatesConfig,
    pub machines: MachinesConfig,
    pub kubernetes: KubernetesConfig,
    pub usb: UsbConfig,
    pub desktop: DesktopConfig,
    pub updates: UpdatesConfig,
    pub notifications: NotificationsConfig,
    pub app: AppConfig,
    pub builds: BuildsConfig,
    /// Settings in the file that do nothing here, which is no mistake.
    #[serde(skip)]
    pub passed_over: Option<PassedOver>,
}

/// Builds between the user's computers (ADR 0045). Both switches are off until the user turns
/// one on, and no update does. A change of the port, the address or a limit counts at the next
/// start of the daemon; one of a limit at the next connection too.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BuildsConfig {
    /// Whether this computer listens and builds for the user's others.
    pub for_others: bool,
    /// Whether builds of this computer go to the user's others.
    pub on_others: bool,
    /// Where it listens.
    pub port: u16,
    /// Which of its addresses it listens on. `None`: all of them.
    pub address: Option<IpAddr>,
    /// For all builders together. `None`: half of the engine's, and at least one.
    pub processors: Option<u32>,
    /// For all builders together. `None`: half of the engine's.
    #[serde(deserialize_with = "optional_size")]
    pub memory: Option<ByteSize>,
    /// For each builder: its cache and what it is building.
    pub disk: ByteSize,
}

impl Default for BuildsConfig {
    fn default() -> Self {
        Self {
            for_others: false,
            on_others: false,
            port: peers::PORT,
            address: None,
            processors: None,
            memory: None,
            disk: ByteSize::gib(20),
        }
    }
}

/// Settings that only the newest hideCore knows that used the data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PassedOver {
    pub version: String,
    pub settings: Vec<String>,
}

impl fmt::Display for PassedOver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { version, settings } = self;
        let (these, are) = match settings.len() {
            1 => ("this setting", "is"),
            _ => ("these settings", "are"),
        };
        write!(
            f,
            "hideCore {version} was used here, and {these} in config.toml {are} not known to this \
             older one, which goes on without: {}",
            settings.join(", ")
        )
    }
}

/// The Linux VM on macOS (and the WSL2 distribution on Windows).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VmConfig {
    /// CPUs the VM may use. `None`: all of the host's.
    pub cpus: Option<u32>,
    /// The most memory the VM may hold. A ceiling, not a reservation: unused
    /// memory goes back to the host. `None`: decided from the host's memory.
    #[serde(deserialize_with = "optional_size")]
    pub memory: Option<ByteSize>,
    /// The largest that the data disk may grow, and the machines' disk beside it
    /// (ADR 0037). They are sparse: each takes only the space it uses.
    pub disk: ByteSize,
    /// Run amd64 images through Rosetta where the host has it.
    pub rosetta: bool,
}

impl Default for VmConfig {
    fn default() -> Self {
        Self {
            cpus: None,
            memory: None,
            disk: ByteSize::gib(64),
            rosetta: true,
        }
    }
}

/// Names for the pages of projects and containers, under
/// `hidecore.localhost` (ADR 0021).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DomainsConfig {
    pub enabled: bool,
    /// The loopback port they are on. `None`: 80, or 7080 when that cannot be
    /// had.
    pub port: Option<u16>,
    /// The same pages over HTTPS (ADR 0027). `None`: not.
    pub https: Option<HttpsConfig>,
}

/// A certificate that the user has for the names.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpsConfig {
    /// A PEM file with the certificate, and those between it and its CA.
    pub certificate: String,
    /// A PEM file with its key.
    pub key: String,
    /// `None`: 443, or 7443 when that cannot be had.
    #[serde(default)]
    pub port: Option<u16>,
}

impl Default for DomainsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            port: None,
            https: None,
        }
    }
}

/// Whom the engine trusts beyond its own list (ADR 0032).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CertificatesConfig {
    /// The certificates that were added to this computer.
    pub from_computer: bool,
}

impl Default for CertificatesConfig {
    fn default() -> Self {
        Self {
            from_computer: true,
        }
    }
}

/// What Linux programs get of this computer's desktop (ADR 0040).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DesktopConfig {
    /// Whether machines and containers can open windows. Which of them do is chosen for each.
    /// On Windows it starts a display server of WSL's, which takes memory by itself. On a Mac it is
    /// off until the user turns it on (ADR 0040, 5).
    pub windows: bool,
    /// Also on a desktop that then gives them the screen and the keyboard.
    pub without_limits: bool,
}

// Everywhere but on Linux it is what could be derived.
#[allow(clippy::derivable_impls)]
impl Default for DesktopConfig {
    fn default() -> Self {
        Self {
            windows: cfg!(target_os = "linux"),
            without_limits: false,
        }
    }
}

/// New versions (ADR 0022).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UpdatesConfig {
    /// Look for them now and then. The app still looks when asked.
    pub check: bool,
}

impl Default for UpdatesConfig {
    fn default() -> Self {
        Self { check: true }
    }
}

/// What the app notifies of, on the system's own way for it (ADR 0049). It applies at once: the
/// daemon has no part in it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NotificationsConfig {
    /// A container ended with an error, and nobody had stopped it.
    pub containers: bool,
    /// This computer's disk is nearly full.
    pub disk: bool,
    /// The engine ended by itself, or could not start.
    pub engine: bool,
    /// There is a new version.
    pub updates: bool,
    /// Something that took long is over.
    pub tasks: bool,
    /// Each with the system's sound.
    pub sound: bool,
}

impl Default for NotificationsConfig {
    fn default() -> Self {
        Self {
            containers: true,
            disk: true,
            engine: true,
            updates: true,
            tasks: true,
            sound: true,
        }
    }
}

/// What happens to the VM when nothing uses it (ADR 0010): with no container
/// running it stops, and its memory goes back to the host; with containers
/// running it may freeze. The next connection starts or resumes it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct IdleConfig {
    pub freeze: FreezePolicy,
    /// How long hideCore must be unused (no connection open or closed, no
    /// container started or stopped) before the VM stops or freezes.
    #[serde(deserialize_with = "duration")]
    pub after: Duration,
}

impl Default for IdleConfig {
    fn default() -> Self {
        Self {
            freeze: FreezePolicy::NoContainers,
            after: Duration::from_secs(5 * 60),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FreezePolicy {
    /// Stop the VM only when no container runs and nothing is connected.
    NoContainers,
    /// Also freeze it, with containers running, when no traffic reaches
    /// them: no CPU, its memory kept.
    NoTraffic,
    /// Keep the VM running.
    Never,
}

/// Host folders the guest may see, mounted at the same paths.
///
/// On macOS the default is where projects and the files tools hand to
/// containers live: every home (`/Users`), other disks (`/Volumes`), and
/// the temporary folders (`/tmp` and `$TMPDIR` under `/var/folders`, both in
/// `/private`). On Linux it is the user's home, `/tmp` and where other disks
/// are mounted.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SharesConfig {
    /// `~` stands for the user's home.
    pub paths: Vec<String>,
}

impl Default for SharesConfig {
    fn default() -> Self {
        Self {
            paths: if cfg!(target_os = "macos") {
                ["/Users", "/Volumes", "/private", "/tmp", "/var/folders"]
                    .map(String::from)
                    .to_vec()
            } else if cfg!(target_os = "linux") {
                ["~", "/tmp", "/mnt", "/media", "/run/media"]
                    .map(String::from)
                    .to_vec()
            } else {
                vec!["~".into()]
            },
        }
    }
}

/// Linux machines (ADR 0023).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MachinesConfig {
    /// The host's folders that machines see, for those without a list of their
    /// own: each writable, or read-only with `:ro` at the end. `~` stands for
    /// the user's home. The VM must have them too (`[shares]`).
    pub shares: Vec<String>,
    /// Whether a machine that nobody uses stops after the time in `[idle]`:
    /// without a shell, anything a shell left running, or a port it listens
    /// on. The next shell starts it. A machine can have a choice of its own.
    pub sleep: bool,
}

impl Default for MachinesConfig {
    fn default() -> Self {
        let shares: &[&str] = if cfg!(target_os = "macos") {
            &["~", "/Volumes"]
        } else {
            &["~"]
        };
        Self {
            shares: shares.iter().map(|path| (*path).to_owned()).collect(),
            sleep: true,
        }
    }
}

/// A Kubernetes cluster on the same Docker (ADR 0038).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct KubernetesConfig {
    /// Without it nothing of it runs, and nothing was downloaded.
    pub enabled: bool,
    /// The loopback port of its API. `None`: 6443, or another one when that cannot be had.
    pub port: Option<u16>,
}

/// What is plugged into this computer, for Linux (ADR 0046). It does nothing where Linux has it
/// anyway, or cannot have it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UsbConfig {
    /// Without it nobody looks at what is plugged in.
    pub enabled: bool,
    /// The [IDs](crate::usb::Device::id) of what goes to Linux whenever it is plugged in.
    pub given: Vec<String>,
}

/// Generated folders that containers keep on the VM's disk, at native speed,
/// instead of the host's (ADR 0017). Only for the projects listed:
///
/// ```toml
/// [hybrid.projects]
/// "~/Git/shop" = ["node_modules", "packages/web/node_modules"]
/// "~/Git/api" = ["target"]
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HybridConfig {
    /// By project folder (`~` stands for the user's home), the folders
    /// below it.
    #[serde(deserialize_with = "hybrid_projects")]
    pub projects: BTreeMap<String, Vec<String>>,
}

/// What only the desktop app reads. It applies at once: the daemon has no
/// part in it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppConfig {
    /// The terminal that shells open in: an application's name on macOS, such
    /// as `"iTerm"`, and a program's elsewhere. `None`: the system's own
    /// choice.
    pub terminal: Option<String>,
    /// The colors: `"system"`, `"dark"` or `"light"`.
    pub theme: Appearance,
    /// Start hideCore when the user logs in, with its item in the menu bar or the tray
    /// and no window. Without it, hideCore starts when the app opens (ADR 0035).
    pub login: bool,
    /// An item in the menu bar on macOS, and in the tray of a Linux desktop that
    /// has one, where the app stays when its window is closed. Without it, closing
    /// the window quits the app.
    pub menu_bar: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            terminal: None,
            theme: Appearance::System,
            login: true,
            menu_bar: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    /// As the system is, and changing with it.
    #[default]
    System,
    Dark,
    Light,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("reading {path}: {source}")]
    Read {
        path: String,
        source: std::io::Error,
    },
    #[error("{0}")]
    Wrong(Wrong),
}

/// What is wrong in the file, and where, in one line for who has to put it right.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wrong {
    pub path: String,
    /// The line's number, from 1, and what it says.
    pub line: Option<(usize, String)>,
    pub problem: String,
}

impl Wrong {
    /// `at` is where in `text`, in bytes.
    pub fn new(path: &Path, text: &str, at: Option<usize>, problem: &str) -> Self {
        let line = at.and_then(|at| text.get(..at)).map(|before| {
            let index = before.matches('\n').count();
            let line = text.lines().nth(index).unwrap_or_default();
            (index + 1, line.trim().to_owned())
        });
        Self {
            path: path.display().to_string(),
            line,
            problem: problem.trim().replace('\n', ", "),
        }
    }

    /// Only where, for a place with little room: `config.toml, line 5`.
    pub fn place(&self) -> String {
        let name = Path::new(&self.path).file_name().unwrap_or_default();
        let name = name.to_string_lossy();
        match &self.line {
            Some((number, _)) => format!("{name}, line {number}"),
            None => name.into_owned(),
        }
    }
}

impl fmt::Display for Wrong {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.path)?;
        match &self.line {
            Some((number, line)) if line.is_empty() => write!(f, ", line {number}")?,
            Some((number, line)) => write!(f, ", line {number} (`{line}`)")?,
            None => {}
        }
        write!(f, ": {}", self.problem)
    }
}

impl Config {
    /// The hybrid folders at the paths the guest finds them: symlinks followed,
    /// and in the letter case they have. `missing` hears of the projects that
    /// are no folders.
    pub fn hybrid_folders(&self, paths: &Paths, missing: impl Fn(&str)) -> Vec<String> {
        let mut found = Vec::new();
        for (project, folders) in &self.hybrid.projects {
            match paths.expand(project).canonicalize() {
                Ok(project) if project.is_dir() => found.extend(
                    folders
                        .iter()
                        .map(|folder| project.join(folder).to_string_lossy().into_owned()),
                ),
                _ => missing(project),
            }
        }
        found
    }

    /// Parses a configuration file's text.
    pub fn parse(text: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(text)
    }

    /// The text that the daemon says it goes by. It took it, so no key in it is a mistake.
    pub fn of_engine(text: &str) -> Option<Self> {
        let mut table = DeTable::parse(text).ok()?;
        pass_over(table.get_mut(), "", None, &mut Vec::new());
        Self::deserialize(toml::Deserializer::from(table)).ok()
    }

    /// Parses the text of the file for the hideCore of `paths`: what a newer one that was there
    /// knows and this one does not is [`Self::passed_over`].
    pub fn parse_for(paths: &Paths, text: &str) -> Result<Self, toml::de::Error> {
        let Some(newest) = Newest::of(&paths.data_dir) else {
            return Self::parse(text);
        };
        let mut table = DeTable::parse(text)?;
        let mut settings = Vec::new();
        pass_over(table.get_mut(), "", Some(&newest.settings), &mut settings);
        let config = Self::deserialize(toml::Deserializer::from(table))?;
        let passed_over = (!settings.is_empty()).then_some(PassedOver {
            version: newest.version,
            settings,
        });
        Ok(Self {
            passed_over,
            ..config
        })
    }

    /// The same, and what is wrong is told with the file and the line.
    pub fn parse_file(paths: &Paths, text: &str) -> Result<Self, ConfigError> {
        Self::parse_for(paths, text).map_err(|error| {
            let at = error.span().map(|span| span.start);
            ConfigError::Wrong(Wrong::new(&paths.config_file, text, at, error.message()))
        })
    }

    /// Reads the configuration file. A missing file means the defaults.
    pub fn load(paths: &Paths) -> Result<Self, ConfigError> {
        Self::load_with_text(paths).map(|(config, _)| config)
    }

    /// The same, and the file's own text: empty for a missing one.
    pub fn load_with_text(paths: &Paths) -> Result<(Self, String), ConfigError> {
        let text = Self::text(&paths.config_file)?.unwrap_or_default();
        Ok((Self::parse_file(paths, &text)?, text))
    }

    /// What is in the file. `None` for a missing one.
    pub fn text(file: &Path) -> Result<Option<String>, ConfigError> {
        let bytes = match std::fs::read(file) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(source) => {
                return Err(ConfigError::Read {
                    path: file.display().to_string(),
                    source,
                });
            }
        };
        String::from_utf8(bytes).map(Some).map_err(|error| {
            let bytes = error.as_bytes();
            // As UTF-16 begins. No line in it can be read.
            let utf16 = bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]);
            let at = (!utf16).then(|| error.utf8_error().valid_up_to());
            let text = String::from_utf8_lossy(bytes);
            let problem = "the file is not UTF-8: open it in your editor and save it as UTF-8";
            ConfigError::Wrong(Wrong::new(file, &text, at, problem))
        })
    }
}

/// Takes out of `table`, which is at `place`, what this hideCore does not know and is in
/// `newest`, or anything if that is `None`. The rest is for the parser to judge, which knows
/// the lines.
fn pass_over(
    table: &mut DeTable<'_>,
    place: &str,
    newest: Option<&[String]>,
    passed: &mut Vec<String>,
) {
    // The table's own way to do so needs names without a place in the text.
    for (name, mut value) in std::mem::take(table) {
        let key = match place {
            "" => name.get_ref().to_string(),
            _ => format!("{place}.{}", name.get_ref()),
        };
        if stays(&key, &mut value, newest, passed) {
            table.insert(name, value);
        }
    }
}

/// Whether the parser is to see `key`, less what is taken out of it.
fn stays(
    key: &str,
    value: &mut Spanned<DeValue<'_>>,
    newest: Option<&[String]>,
    passed: &mut Vec<String>,
) -> bool {
    if SETTINGS.contains(&key) {
        return true;
    }
    let ours = SETTINGS.iter().any(|one| is_below(one, key));
    if !ours && newest.is_none_or(|newest| newest.iter().any(|one| one == key)) {
        passed.push(key.to_owned());
        return false;
    }
    let DeValue::Table(table) = value.get_mut() else {
        return true;
    };
    pass_over(table, key, newest, passed);
    let theirs = newest.is_some_and(|newest| newest.iter().any(|one| is_below(one, key)));
    // What is left of a section of theirs is a mistake in it.
    ours || !theirs || !table.is_empty()
}

/// Whether `setting` is in the section `section`.
fn is_below(setting: &str, section: &str) -> bool {
    let rest = setting.strip_prefix(section);
    rest.is_some_and(|rest| rest.starts_with('.'))
}

/// A size in bytes. In the file: a number of bytes, or a string such as
/// `"8 GiB"`, `"512M"` or `"2g"` (powers of 1024).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ByteSize(pub u64);

impl ByteSize {
    pub const fn mib(n: u64) -> Self {
        Self(n * 1024 * 1024)
    }

    pub const fn gib(n: u64) -> Self {
        Self(n * 1024 * 1024 * 1024)
    }
}

impl fmt::Display for ByteSize {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
        let mut value = self.0;
        let mut unit = 0;
        while unit < UNITS.len() - 1 && value >= 1024 && value.is_multiple_of(1024) {
            value /= 1024;
            unit += 1;
        }
        write!(f, "{value} {}", UNITS[unit])
    }
}

impl FromStr for ByteSize {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let split = text
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(text.len());
        let (number, unit) = text.split_at(split);
        let number: u64 = number
            .parse()
            .map_err(|_| format!("{text:?} is not a size, such as \"8 GiB\""))?;
        let shift = match unit.trim().to_ascii_lowercase().as_str() {
            "" | "b" => 0,
            "k" | "kb" | "kib" => 10,
            "m" | "mb" | "mib" => 20,
            "g" | "gb" | "gib" => 30,
            "t" | "tb" | "tib" => 40,
            other => return Err(format!("unknown size unit {other:?} in {text:?}")),
        };
        number
            .checked_mul(1 << shift)
            .map(ByteSize)
            .ok_or_else(|| format!("{text:?} is too large"))
    }
}

impl<'de> Deserialize<'de> for ByteSize {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Bytes(u64),
            Text(String),
        }
        match Raw::deserialize(deserializer)? {
            Raw::Bytes(bytes) => Ok(ByteSize(bytes)),
            Raw::Text(text) => text.parse().map_err(serde::de::Error::custom),
        }
    }
}

fn optional_size<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<ByteSize>, D::Error> {
    ByteSize::deserialize(deserializer).map(Some)
}

fn hybrid_projects<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, Vec<String>>, D::Error> {
    let projects = BTreeMap::<String, Vec<String>>::deserialize(deserializer)?;
    for folder in projects.values().flatten() {
        let mut parts = Path::new(folder).components().peekable();
        if parts.peek().is_none() || !parts.all(|part| matches!(part, Component::Normal(_))) {
            return Err(serde::de::Error::custom(format!(
                "{folder:?} is not a folder inside the project, such as \"node_modules\""
            )));
        }
    }
    Ok(projects)
}

/// Parses a duration: a number of seconds, or a string such as `"90s"`,
/// `"5m"` or `"1h"`.
pub fn parse_duration(text: &str) -> Result<Duration, String> {
    let text = text.trim();
    let split = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let number: u64 = number
        .parse()
        .map_err(|_| format!("{text:?} is not a duration, such as \"5m\""))?;
    let seconds = match unit.trim() {
        "" | "s" => 1,
        "m" => 60,
        "h" => 60 * 60,
        other => return Err(format!("unknown duration unit {other:?} in {text:?}")),
    };
    number
        .checked_mul(seconds)
        .map(Duration::from_secs)
        .ok_or_else(|| format!("{text:?} is too long"))
}

fn duration<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Duration, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Seconds(u64),
        Text(String),
    }
    match Raw::deserialize(deserializer)? {
        Raw::Seconds(seconds) => Ok(Duration::from_secs(seconds)),
        Raw::Text(text) => parse_duration(&text).map_err(serde::de::Error::custom),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_file_is_the_defaults() {
        let config = Config::parse("").unwrap();
        assert_eq!(config, Config::default());
        assert_eq!(config.vm.disk, ByteSize::gib(64));
        assert_eq!(config.idle.freeze, FreezePolicy::NoContainers);
        assert_eq!(config.idle.after, Duration::from_secs(300));
        if cfg!(target_os = "macos") {
            assert_eq!(
                config.shares.paths,
                ["/Users", "/Volumes", "/private", "/tmp", "/var/folders"]
            );
        } else if cfg!(target_os = "linux") {
            let paths = ["~", "/tmp", "/mnt", "/media", "/run/media"];
            assert_eq!(config.shares.paths, paths);
        } else {
            assert_eq!(config.shares.paths, ["~"]);
        }
        assert!(config.hybrid.projects.is_empty());
    }

    /// What the parser itself knows in the section `place`, and below.
    fn known(place: &str, found: &mut Vec<String>) {
        let text = match place {
            "" => "zzz = 1".to_owned(),
            _ => format!("[{place}]\nzzz = 1"),
        };
        let error = Config::parse(&text).expect_err("no such setting");
        let Some((_, names)) = error.message().split_once("unknown field `zzz`, expected ") else {
            // No section, but a setting.
            return found.push(place.to_owned());
        };
        for name in names.split('`').skip(1).step_by(2) {
            let place = match place {
                "" => name.to_owned(),
                _ => format!("{place}.{name}"),
            };
            known(&place, found);
        }
    }

    #[test]
    fn the_list_has_every_setting() {
        let mut found = Vec::new();
        known("", &mut found);
        assert_eq!(SETTINGS.to_vec(), found);
    }

    #[test]
    fn a_newer_ones_settings_are_no_mistake() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::for_home(home.path());
        std::fs::create_dir_all(&paths.data_dir).unwrap();
        let text = "[app]\nsound = true\ntheme = \"dark\"\n\n[cluster]\non = true\n\n\
                    [cluster.limits]\nmemory = 1\n[hybrid.projects]\n\"~/a\" = [\"b\"]\n";
        assert!(
            Config::parse_for(&paths, text).is_err(),
            "nobody newer was here"
        );
        let mark = r#"{"format":1,"version":"99.0.0","newest":{"version":"99.0.0",
            "settings":["app.sound","app.theme","cluster.on","cluster.limits"]}}"#;
        std::fs::write(paths.data_dir.join("data.json"), mark).unwrap();
        let config = Config::parse_for(&paths, text).unwrap();
        assert_eq!(config.app.theme, Appearance::Dark);
        assert_eq!(config.hybrid.projects["~/a"], ["b"]);
        let passed = config.passed_over.unwrap();
        let passed = passed.settings.join(" ");
        assert_eq!(passed, "app.sound cluster.limits cluster.on");
        for text in ["[app]\n", "[cluster]\n"] {
            let config = Config::parse_for(&paths, text).unwrap();
            assert_eq!(config, Config::default(), "{text}");
        }
        // Mistakes stay mistakes, in their line.
        for (text, line) in [
            ("[app]\nsound = true\nthem = 1\n", 3),
            ("[app]\nsound = true\n\n[cluster]\nonn = true\n", 4),
            ("[app]\nsound = true\ntheme = \"blue\"\n", 3),
            ("[clusters]\n", 1),
        ] {
            let error = Config::parse_file(&paths, text).unwrap_err().to_string();
            assert!(error.contains(&format!("line {line} ")), "{error}");
        }
        // The daemon took this one.
        assert!(
            Config::of_engine("[app]\nsound = 1\nlogin = false\n").is_some_and(|c| !c.app.login)
        );
        assert!(Config::of_engine("[app]\nlogin = 2\n").is_none());
    }

    #[test]
    fn reads_every_section() {
        let config = Config::parse(
            r#"
            [vm]
            cpus = 4
            memory = "8 GiB"
            disk = 68719476736
            rosetta = false

            [idle]
            freeze = "no-traffic"
            after = "90s"

            [shares]
            paths = ["~", "/Volumes/Work"]

            [machines]
            shares = ["~/Git:ro"]
            sleep = false

            [hybrid.projects]
            "~/Git/shop" = ["node_modules", "packages/web/node_modules"]

            [app]
            terminal = "iTerm"
            "#,
        )
        .unwrap();
        assert_eq!(config.vm.cpus, Some(4));
        assert_eq!(config.vm.memory, Some(ByteSize::gib(8)));
        assert_eq!(config.vm.disk, ByteSize::gib(64));
        assert!(!config.vm.rosetta);
        assert_eq!(config.idle.freeze, FreezePolicy::NoTraffic);
        assert_eq!(config.idle.after, Duration::from_secs(90));
        assert_eq!(config.shares.paths, ["~", "/Volumes/Work"]);
        assert_eq!(config.machines.shares, ["~/Git:ro"]);
        assert!(!config.machines.sleep);
        assert_eq!(config.app.terminal.as_deref(), Some("iTerm"));
        assert_eq!(
            config.hybrid.projects["~/Git/shop"],
            ["node_modules", "packages/web/node_modules"]
        );
    }

    #[test]
    fn unknown_keys_are_errors() {
        let error = Config::parse("[vm]\ncpu = 4\n").unwrap_err().to_string();
        assert!(error.contains("cpu"), "{error}");
        assert!(Config::parse("[network]\n").is_err());
    }

    /// As Notepad saves it when asked to, and older editors by themselves.
    #[test]
    fn a_file_that_is_not_utf8_says_what_to_do() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("config.toml");
        assert_eq!(Config::text(&file).unwrap(), None);
        let read = |bytes: &[u8]| {
            std::fs::write(&file, bytes).unwrap();
            Config::text(&file).map_err(|error| match error {
                ConfigError::Wrong(wrong) => wrong,
                ConfigError::Read { .. } => panic!("{error}"),
            })
        };
        let marked = "\u{feff}[app]\r\nlogin = false\r\n";
        assert_eq!(read(marked.as_bytes()).unwrap().as_deref(), Some(marked));

        let latin = read(b"[app]\r\n# caf\xe9\r\nlogin = false\r\n").unwrap_err();
        assert_eq!(latin.place(), "config.toml, line 2");
        assert_eq!(latin.line, Some((2, "# caf\u{fffd}".into())));
        assert!(latin.to_string().ends_with("save it as UTF-8"), "{latin}");

        for (mark, bytes) in [
            ([0xff, 0xfe], u16::to_le_bytes as fn(u16) -> [u8; 2]),
            ([0xfe, 0xff], u16::to_be_bytes),
        ] {
            let text = "[app]\r\n".encode_utf16().flat_map(bytes);
            let wide: Vec<u8> = mark.into_iter().chain(text).collect();
            let wide = read(&wide).unwrap_err();
            assert_eq!((wide.place().as_str(), &wide.line), ("config.toml", &None));
            assert!(
                wide.to_string()
                    .contains("config.toml: the file is not UTF-8")
            );
        }
    }

    #[test]
    fn what_is_wrong_is_told_with_its_line() {
        let mut paths = Paths::for_home(Path::new("/a"));
        paths.config_file = "/a/config.toml".into();
        let said = |text: &str| {
            let error = Config::parse_file(&paths, text);
            error.unwrap_err().to_string()
        };
        let unknown = said("# mine\n\n[vm]\n  cpu = 4 # not all\n");
        assert!(
            unknown
                .starts_with("/a/config.toml, line 4 (`cpu = 4 # not all`): unknown field `cpu`"),
            "{unknown}"
        );
        for (text, line) in [
            ("[engine]\n", "line 1 (`[engine]`)"),
            ("[vm]\ncpus = \"four\"\n", "line 2 (`cpus = \"four\"`)"),
            ("[vm]\nmemory = \"8 parsecs\"\n", "line 2 ("),
            ("[idle]\nfreeze = \"often\"\n", "line 2 ("),
            ("[vm]\r\ncpus = 4\r\ndisk 4\r\n", "line 3 (`disk 4`)"),
            ("[vm]\ncpus = 1\ncpus = 2\n", "line 3 ("),
            ("[domains.https]\nkey = \"a\"\n", "line 1 ("),
            ("[vm]\ncpus =", "line 2 ("),
        ] {
            let said = said(text);
            assert!(said.contains(line), "{said}");
            assert_eq!(said.lines().count(), 1, "{said}");
        }
    }

    /// Every key that a released version took, with every kind of value. A newer one takes
    /// them all, or it would not start where the older one did: nothing here is ever changed
    /// or taken out, whatever becomes of the setting. New ones are added at the release.
    const RELEASED: &[&str] = &[
        // 0.1.0 to 0.3.0
        r#"
        [vm]
        cpus = 4
        memory = "8 GiB"
        disk = 68719476736
        rosetta = false
        [idle]
        freeze = "no-containers"
        after = 600
        [shares]
        paths = ["~", "/Volumes/Work"]
        [machines]
        shares = ["~", "~/Git:ro"]
        sleep = false
        [hybrid.projects]
        "~/Git/shop" = ["node_modules", "packages/web/node_modules"]
        [domains]
        enabled = true
        port = 7080
        [domains.https]
        certificate = "~/own.pem"
        key = "~/own.key"
        port = 7443
        [updates]
        check = false
        [app]
        terminal = "iTerm"
        menu_bar = true
        "#,
        "[idle]\nfreeze = \"no-traffic\"\nafter = \"90s\"\n[vm]\nmemory = \"512M\"\ndisk = \"1tb\"\n",
        "[idle]\nfreeze = \"never\"\nafter = \"1h\"\n[vm]\nmemory = 4294967296\ndisk = \"64 g\"\n",
        "domains.https = { certificate = \"a\", key = \"b\" }\n[hybrid]\n[machines]\n[shares]\n",
        // 0.4.0
        "[app]\nlogin = false\ntheme = \"system\"\n",
        "[app]\nlogin = true\ntheme = \"dark\"\n",
        "[app]\ntheme = \"light\"\n",
        // 0.5.0
        "[certificates]\nfrom_computer = false\n",
        // After 0.6.0
        "[kubernetes]\nenabled = true\nport = 6443\n",
        "[desktop]\nwindows = false\nwithout_limits = true\n",
        // After 0.7.0
        "[usb]\nenabled = true\ngiven = [\"usb-FTDI_FT232R_USB_UART_A5-if00-port0\"]\n",
        // After 0.8.0
        "[notifications]\ncontainers = false\ndisk = false\nengine = false\nupdates = false\n\
         tasks = false\nsound = false\n",
        "[builds]\nfor_others = true\non_others = true\nport = 24642\naddress = \"10.0.0.5\"\n\
         processors = 4\nmemory = \"8 GiB\"\ndisk = \"20 GiB\"\n",
    ];

    #[test]
    fn what_an_older_version_took_is_taken() {
        for text in RELEASED {
            Config::parse(text).unwrap_or_else(|error| panic!("{error}"));
        }
    }

    /// Each key that there is, which the errors list, is in the texts above.
    #[test]
    fn every_key_is_among_the_released() {
        fn has(table: &toml::Table, path: &[&str]) -> bool {
            let Some((first, rest)) = path.split_first() else {
                return true;
            };
            let value = table.get(*first);
            value.is_some_and(|value| {
                rest.is_empty() || value.as_table().is_some_and(|table| has(table, rest))
            })
        }
        let released: Vec<toml::Table> =
            RELEASED.iter().map(|text| text.parse().unwrap()).collect();
        let mut found = 0;
        let mut left = vec![Vec::<String>::new()];
        while let Some(path) = left.pop() {
            let mut inside = path.clone();
            inside.push("no_such_key".into());
            let text = format!("{} = 1\n", inside.join("."));
            let error = Config::parse(&text).unwrap_err().to_string();
            // Of one that holds a value instead of keys.
            let Some((_, keys)) = error.split_once("unknown field `no_such_key`, expected ") else {
                continue;
            };
            for key in keys.split('`').skip(1).step_by(2) {
                let mut path = path.clone();
                path.push(key.to_owned());
                let names: Vec<&str> = path.iter().map(String::as_str).collect();
                assert!(released.iter().any(|table| has(table, &names)), "{names:?}");
                found += 1;
                left.push(path);
            }
        }
        assert_eq!(
            found, 55,
            "how many there are, or the errors list them no more"
        );
    }

    #[test]
    fn hybrid_folders_stay_inside_their_project() {
        for folder in ["", ".", "..", "../other", "/tmp", "a/../../b"] {
            let text = format!("[hybrid.projects]\n\"~/app\" = [{folder:?}]\n");
            assert!(Config::parse(&text).is_err(), "{folder:?}");
        }
    }

    #[test]
    fn sizes() {
        assert_eq!("512M".parse(), Ok(ByteSize::mib(512)));
        assert_eq!("2g".parse(), Ok(ByteSize::gib(2)));
        assert_eq!("8 GiB".parse(), Ok(ByteSize::gib(8)));
        assert_eq!("1024".parse(), Ok(ByteSize(1024)));
        assert!("8 parsecs".parse::<ByteSize>().is_err());
        assert!("GiB".parse::<ByteSize>().is_err());
        assert!("99999999999 TiB".parse::<ByteSize>().is_err());
        assert_eq!(ByteSize::gib(8).to_string(), "8 GiB");
        assert_eq!(ByteSize(1536).to_string(), "1536 B");
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("45"), Ok(Duration::from_secs(45)));
        assert_eq!(parse_duration("5m"), Ok(Duration::from_secs(300)));
        assert_eq!(parse_duration("1h"), Ok(Duration::from_secs(3600)));
        assert!(parse_duration("soon").is_err());
        assert!(parse_duration("5d").is_err());
        assert_eq!(
            Config::parse("[idle]\nafter = 600\n").unwrap().idle.after,
            Duration::from_secs(600)
        );
    }

    #[test]
    fn a_missing_file_is_the_defaults() {
        let config = Config::load(&Paths::for_home(Path::new("/nonexistent"))).unwrap();
        assert_eq!(config, Config::default());
    }
}
