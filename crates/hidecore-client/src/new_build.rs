//! Building a folder with Docker's own command line, which sends the folder and has the
//! user's logins to registries, and the cache that all builds share.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use crate::builds::Build;
use crate::command_line::{self, Plugin};
use crate::docker::{Engine, Payload};
use crate::hidden::Hidden;
use crate::model::array;
use crate::show::Size;
use crate::work::{Part, Worker};

/// What is to be built. The values of its arguments may be secrets: they are in no error
/// and in none of its output.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct NewBuild {
    pub folder: PathBuf,
    /// The Dockerfile, in the folder or by its whole path. Without one it is `Dockerfile`.
    pub file: Option<PathBuf>,
    /// The names the image gets, as `shop:1`.
    pub names: Vec<String>,
    pub target: Option<String>,
    /// Such as `linux/arm64`. Without any, it is this computer's.
    pub platforms: Vec<String>,
    pub arguments: BTreeMap<String, String>,
    pub labels: BTreeMap<String, String>,
    pub network: Option<String>,
}

impl NewBuild {
    /// The same as one that was built from a folder here, or why it cannot be.
    pub fn again(build: &Build) -> Result<Self, &'static str> {
        let folder = build.folder.as_ref();
        let folder = folder.ok_or("not from a folder here")?;
        if build.has_contexts {
            return Err("it used more than its folder");
        }
        let words = |text: &Option<String>| {
            let text = text.as_deref().unwrap_or_default().split(',');
            let words = text.map(str::trim).filter(|word| !word.is_empty());
            words.map(str::to_owned).collect()
        };
        Ok(Self {
            folder: folder.into(),
            file: match &build.file_path {
                Some(path) => Some(path.into()),
                None => Some(build.file.as_str().into()),
            },
            names: build.images.clone(),
            target: build.target.clone(),
            platforms: words(&build.platforms),
            arguments: build.arguments.clone(),
            labels: build.labels.clone(),
            network: build.network.clone(),
        })
    }

    /// The whole path of the Dockerfile.
    fn dockerfile(&self) -> PathBuf {
        let file = self.file.as_deref().unwrap_or(Path::new("Dockerfile"));
        self.folder.join(file)
    }

    /// What is wrong with it, before Docker is asked. It looks at the disk.
    pub fn check(&self) -> Result<(), String> {
        if self.folder.as_os_str().is_empty() {
            return Err("It needs a folder".to_owned());
        }
        if !self.folder.is_absolute() || !self.folder.is_dir() {
            return Err(format!("There is no folder {}", self.folder.display()));
        }
        let file = self.dockerfile();
        if !file.is_file() {
            return Err(format!("There is no file {}", file.display()));
        }
        for (name, value) in &self.arguments {
            if name.is_empty() {
                return Err("An argument has no name".to_owned());
            }
            if name.contains(['=', '\0']) || value.contains('\0') {
                return Err("An argument has a character that it cannot have".to_owned());
            }
        }
        if cfg!(windows)
            && let Some((one, other)) = self.alike()
        {
            return Err(format!(
                "The arguments {one} and {other} differ only in their capitals, and Windows \
                 would give both the same value. Give one of them a default in the Dockerfile"
            ));
        }
        Ok(())
    }

    /// Two arguments that go through the environment and would be one variable where names
    /// do not differ by their capitals.
    fn alike(&self) -> Option<(&str, &str)> {
        let mut known = BTreeMap::new();
        let mut names = self.arguments.keys().filter(|name| !is_docker_s(name));
        names.find_map(|name| {
            let before = known.insert(name.to_uppercase(), name)?;
            Some((before.as_str(), name.as_str()))
        })
    }

    /// What it is called: the image it makes, or else its folder.
    pub fn name(&self) -> String {
        match (self.names.first(), self.folder.file_name()) {
            (Some(name), _) => name.clone(),
            (None, Some(folder)) => folder.to_string_lossy().into_owned(),
            (None, None) => self.folder.display().to_string(),
        }
    }

    fn tell(&self, command: &mut Command) {
        // The default builder is the engine's own, whichever the user chose elsewhere.
        command
            .args(["buildx", "build", "--builder", "default"])
            .args(["--progress", "plain", "--file"])
            .arg(self.dockerfile())
            .env("NO_COLOR", "1");
        for name in &self.names {
            command.args(["--tag", name]);
        }
        if let Some(target) = &self.target {
            command.args(["--target", target]);
        }
        if let Some(network) = &self.network {
            command.args(["--network", network]);
        }
        if !self.platforms.is_empty() {
            command.args(["--platform", &self.platforms.join(",")]);
        }
        for (name, value) in &self.labels {
            command.arg("--label").arg(format!("{name}={value}"));
        }
        for (name, value) in &self.arguments {
            // By its name alone the value comes from the environment: others can list the
            // words of a command.
            if is_docker_s(name) {
                command.arg("--build-arg").arg(format!("{name}={value}"));
            } else {
                command.args(["--build-arg", name]).env(name, value);
            }
        }
        command.arg(&self.folder);
    }
}

/// Whether the command itself would go by a variable of this name.
fn is_docker_s(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    let begins = ["DOCKER_", "BUILDX_", "BUILDKIT_", "COMPOSE_", "OTEL_"];
    let own = [
        "HOME",
        "PATH",
        "TMPDIR",
        "USERPROFILE",
        "NO_COLOR",
        "GODEBUG",
        "LD_PRELOAD",
    ];
    // Docker and its plugins find their own files by these.
    let windows = [
        "SYSTEMROOT",
        "WINDIR",
        "TEMP",
        "TMP",
        "APPDATA",
        "LOCALAPPDATA",
        "PROGRAMDATA",
        "PROGRAMFILES",
        "PATHEXT",
        "COMSPEC",
    ];
    name.ends_with("_PROXY")
        || (cfg!(windows) && windows.contains(&name.as_str()))
        || own.contains(&name.as_str())
        || begins.iter().any(|begin| name.starts_with(begin))
}

/// Builds it. `socket` is the engine's.
pub fn build(socket: &Path, new: &NewBuild, worker: &Worker) -> io::Result<()> {
    new.check().map_err(io::Error::other)?;
    let hidden = Hidden::secrets(&new.arguments);
    let steps = Mutex::new(Steps::default());
    let mut command = command_line::docker(socket);
    new.tell(&mut command);
    let built = worker.run_heard(&mut command, |line| {
        if let std::borrow::Cow::Owned(text) = hidden.hide(&line.text) {
            line.text = text;
        }
        let mut steps = steps.lock().expect("never poisoned");
        let heard = steps.take(&line.text);
        if let Some(step) = heard {
            worker.step(step);
        }
        if let Some(part) = steps.part() {
            worker.part(part);
        }
        true
    });
    built.map_err(|error| {
        if error.kind() == io::ErrorKind::Interrupted {
            return error;
        }
        let text = Plugin::Buildx.explain(error).to_string();
        let text = text.trim_start_matches("ERROR: ");
        let text = text.trim_start_matches("failed to build: ");
        let text = text.trim_start_matches("failed to solve: ");
        io::Error::other(Hidden::all(&new.arguments).hide(text).into_owned())
    })
}

/// How far a build is, by what it writes: `#5 [base 2/4] RUN make`, and later
/// `#5 DONE 0.3s`.
#[derive(Default)]
struct Steps {
    /// By the number of a step that counts: whether it is over.
    over: BTreeMap<u32, bool>,
    /// How many steps each stage has.
    stages: BTreeMap<String, u64>,
    known: BTreeSet<u32>,
}

impl Steps {
    /// What it is at, if that is another step than before.
    fn take(&mut self, line: &str) -> Option<String> {
        let (number, text) = line.strip_prefix('#')?.split_once(' ')?;
        let number = number.parse().ok()?;
        if ["DONE", "CACHED", "ERROR", "CANCELED"]
            .iter()
            .any(|end| text.split([' ', ':']).next() == Some(end))
        {
            if let Some(over) = self.over.get_mut(&number) {
                *over = true;
            }
            return None;
        }
        if !self.known.insert(number) {
            return None;
        }
        // The stages tell of the steps still to come. The rest is around them.
        if let Some((stage, _)) = text.strip_prefix('[').and_then(|text| text.split_once(']')) {
            let (stage, count) = stage.rsplit_once(' ').unwrap_or(("", stage));
            let count = count.split_once('/').and_then(|(at, all)| {
                at.parse::<u64>().ok()?;
                all.parse::<u64>().ok()
            });
            if let Some(count) = count {
                self.stages.insert(stage.to_owned(), count);
                self.over.insert(number, false);
            }
        }
        Some(text.to_owned())
    }

    fn part(&self) -> Option<Part> {
        (!self.stages.is_empty()).then(|| Part::Items {
            done: self.over.values().filter(|over| **over).count() as u64,
            total: self.stages.values().sum(),
        })
    }
}

/// What builds left to go faster the next time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cache {
    pub size: u64,
    /// What comes back without it. The rest is in images too, or in use.
    pub own: u64,
}

pub fn cache(engine: &Engine) -> io::Result<Cache> {
    let answer = engine.get("/system/df", &[("type", "build-cache")])?;
    let mut cache = Cache::default();
    for part in array(&answer["BuildCache"]) {
        let size = part["Size"].as_u64().unwrap_or(0);
        cache.size += size;
        let is = |key: &str| part[key].as_bool().unwrap_or(false);
        if !is("Shared") && !is("InUse") {
            cache.own += size;
        }
    }
    Ok(cache)
}

/// Deletes all of the cache that no build uses now.
pub fn clear_cache(engine: &Engine, worker: &Worker) -> io::Result<()> {
    use std::io::Read;

    let mut answer = engine.send(
        "/build/prune",
        &[("all", "1")],
        Payload::Nothing,
        |stopper| worker.hold(stopper),
    )?;
    let mut text = String::new();
    answer.read_to_string(&mut text)?;
    let answer: serde_json::Value = serde_json::from_str(&text)?;
    let freed = answer["SpaceReclaimed"].as_u64().unwrap_or(0);
    worker.say(format!("Cleared {}", Size(freed)));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        let pairs = pairs.iter();
        pairs
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn names_that_windows_takes_for_one() {
        let alike = |names: &[&str]| {
            let arguments = names
                .iter()
                .map(|name| ((*name).to_owned(), "1".to_owned()));
            let new = NewBuild {
                arguments: arguments.collect(),
                ..Default::default()
            };
            new.alike().map(|(one, other)| format!("{one} {other}"))
        };
        assert_eq!(alike(&["TAG", "OTHER", "tag"]).as_deref(), Some("TAG tag"));
        assert_eq!(alike(&["TAG", "TAGS"]), None);
        // Those are words of the command, and stay two.
        assert_eq!(alike(&["HTTP_PROXY", "http_proxy"]), None);
    }

    #[test]
    fn no_value_is_a_word_of_the_command() {
        let new = NewBuild {
            folder: "/src/shop".into(),
            names: vec!["shop:1".into()],
            platforms: vec!["linux/amd64".into(), "linux/arm64".into()],
            arguments: map(&[("TOKEN_X", "s3cr3t"), ("PATH", "/bin")]),
            ..NewBuild::default()
        };
        let mut command = Command::new("docker");
        new.tell(&mut command);
        let words: Vec<_> = command
            .get_args()
            .map(|word| word.to_string_lossy())
            .collect();
        let words = words.join(" ");
        assert!(words.ends_with(" /src/shop"), "{words}");
        assert!(words.contains("--platform linux/amd64,linux/arm64 "));
        assert!(words.contains("--build-arg TOKEN_X") && !words.contains("s3cr3t"));
        // That would have changed what runs.
        assert!(words.contains("--build-arg PATH=/bin"), "{words}");
        let variables: Vec<_> = command.get_envs().collect();
        assert!(variables.contains(&("TOKEN_X".as_ref(), Some("s3cr3t".as_ref()))));
        assert!(!variables.iter().any(|(name, _)| *name == "PATH"));
    }

    #[test]
    fn it_is_counted_by_the_steps_of_its_stages() {
        let mut steps = Steps::default();
        let mut hear = |line: &str| (steps.take(line), steps.part());
        assert_eq!(hear("#0 building with \"default\" instance").1, None);
        assert_eq!(hear("#1 [internal] load build definition").1, None);
        let part = |done, total| Some(Part::Items { done, total });
        let from = "[base 1/2] FROM alpine:3";
        assert_eq!(hear(&format!("#4 {from}")), (Some(from.into()), part(0, 2)));
        assert_eq!(hear("#4 resolve alpine:3 0.0s done"), (None, part(0, 2)));
        assert_eq!(hear("#4 CACHED"), (None, part(1, 2)));
        assert_eq!(hear("#5 [linux/arm64 stage-1 2/3] RUN x").1, part(1, 5));
        assert_eq!(hear("#6 [2/3] COPY a b").1, part(1, 8));
        assert_eq!(hear("#5 DONE 0.3s").1, part(2, 8));
        assert_eq!(hear("#6 ERROR: not found").1, part(3, 8));
        assert_eq!(hear("#5 [linux/arm64 stage-1 2/3] RUN x").0, None);
        assert_eq!(hear("Dockerfile:3").0, None);
    }

    #[test]
    fn it_needs_a_folder_with_a_dockerfile() {
        let folder = tempfile::tempdir().unwrap();
        let mut new = NewBuild {
            folder: folder.path().into(),
            ..NewBuild::default()
        };
        assert!(new.check().unwrap_err().ends_with("Dockerfile"));
        std::fs::write(folder.path().join("api.Dockerfile"), "FROM scratch").unwrap();
        new.file = Some("api.Dockerfile".into());
        assert_eq!(new.check(), Ok(()));
        assert_eq!(
            new.name(),
            folder.path().file_name().unwrap().to_str().unwrap()
        );
        new.arguments = map(&[("a=b", "s3cr3t")]);
        assert!(!new.check().unwrap_err().contains("s3cr3t"));
        new.folder = folder.path().join("none");
        assert!(new.check().unwrap_err().starts_with("There is no folder"));
        new.folder = "shop".into();
        assert!(new.check().is_err());
    }
}
