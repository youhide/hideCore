//! What was built, and what is being built: BuildKit's own history, which it
//! tells as it happens, and the steps of one build with their output.

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::Value;

use crate::answer::{MOST_ITEMS, marked, shown};
use crate::buildkit::call;
use crate::buildkit::messages::{
    BuildHistoryEvent, BuildHistoryRecord, BuildHistoryRequest, EventType, StatusRequest,
    StatusResponse, Timestamp, UpdateBuildHistoryRequest, UpdateBuildHistoryResponse,
};
use crate::docker::{Engine, Stopper};
use crate::hidden::Hidden;
use crate::logs::{Lines, LogLine};
use crate::time::Time;

/// The lines of a step kept: its last ones.
const MOST_LINES: usize = 5_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BuildState {
    Running,
    Done,
    Cancelled,
    /// And why.
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Build {
    /// BuildKit's reference to it.
    pub id: String,
    pub state: BuildState,
    /// The names it gave to the image it made.
    pub images: Vec<String>,
    /// The folder it was started from, when it was on this machine.
    pub folder: Option<String>,
    pub file: String,
    /// Where that is, when it is not in the folder under its usual name.
    pub file_path: Option<String>,
    /// The stage of the file it stopped at, when not the last.
    pub target: Option<String>,
    pub arguments: BTreeMap<String, String>,
    pub platforms: Option<String>,
    /// The labels that were asked for, besides those of the file.
    pub labels: BTreeMap<String, String>,
    /// The network its steps are in, when not the usual one.
    pub network: Option<String>,
    /// Whether it had other folders or images by name, which nobody wrote down.
    pub has_contexts: bool,
    /// What Docker may have the image it made under.
    pub made: Vec<String>,
    /// The repository and the commit.
    pub source: Option<String>,
    pub started: Time,
    pub ended: Option<Time>,
    pub steps: u32,
    /// Those of the steps that were done already.
    pub cached: u32,
    pub warnings: u32,
}

/// What buildx wrote about a build on this machine, which BuildKit does not
/// know.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Local {
    folder: Option<String>,
    file: Option<String>,
}

impl Build {
    fn read(record: &BuildHistoryRecord, local: Local) -> Option<Self> {
        let attribute = |name: &str| {
            let value = record.attributes.get(name)?;
            (!value.is_empty()).then(|| shown(value))
        };
        let named = |prefix: &str| -> BTreeMap<_, _> {
            let all = record.attributes.iter();
            all.filter_map(|(name, value)| {
                Some((name.strip_prefix(prefix)?.to_owned(), value.clone()))
            })
            .collect()
        };
        let arguments = named("build-arg:");
        let ended = record.completed_at.as_ref().map(time);
        let state = match (&record.error, ended) {
            // Nobody waits for it any more.
            (Some(error), _) if error.code == 1 => BuildState::Cancelled,
            (Some(error), _) => {
                let hidden = Hidden::all(&arguments);
                BuildState::Failed(shown(&hidden.hide(&error.message)))
            }
            (None, Some(_)) => BuildState::Done,
            (None, None) => BuildState::Running,
        };
        let mut images: Vec<_> = record
            .exporters
            .iter()
            .filter_map(|exporter| exporter.attributes.get("name"))
            .flat_map(|names| names.split(','))
            .filter(|name| !name.is_empty())
            .map(|name| shown(&short_image(name)))
            .collect();
        images.dedup();
        // Docker's older store has an image under the digest of its configuration.
        let config = record.exporter_response.get("containerimage.config.digest");
        let result = record.result.iter();
        let results = result.flat_map(|result| result.first.iter().chain(result.all.values()));
        let mut made: Vec<_> = results
            .map(|one| shown(&one.digest))
            .chain(config.cloned())
            .collect();
        made.sort();
        made.dedup();
        let remote = attribute("context").filter(|context| context.contains("://"));
        Some(Self {
            id: shown(&record.reference),
            state,
            images,
            folder: local.folder,
            file_path: local.file,
            file: attribute("filename").unwrap_or_else(|| "Dockerfile".to_owned()),
            target: attribute("target"),
            arguments,
            labels: named("label:"),
            network: attribute("force-network-mode"),
            has_contexts: !named("context:").is_empty(),
            made,
            platforms: attribute("platform"),
            source: remote.or_else(|| {
                let source = attribute("vcs:source")?;
                Some(match attribute("vcs:revision") {
                    Some(revision) => format!("{source} at {revision}"),
                    None => source,
                })
            }),
            started: time(record.created_at.as_ref()?),
            ended,
            steps: count(record.total_steps),
            cached: count(record.cached_steps),
            warnings: count(record.warnings),
        })
    }

    /// What to call it: the image it makes, or else where it comes from.
    pub fn name(&self) -> String {
        if let Some(image) = self.images.first() {
            return image.clone();
        }
        let folder = self.folder.as_deref().map(Path::new);
        let folder = folder.and_then(|folder| folder.file_name());
        let mut name = match (folder, &self.source) {
            (Some(folder), _) => folder.to_string_lossy().into_owned(),
            (None, Some(source)) => source.clone(),
            (None, None) => self.id.chars().take(12).collect(),
        };
        if self.file != "Dockerfile" {
            name = format!("{name}/{}", self.file);
        }
        name
    }

    /// How long it took, or takes until `now`, in seconds.
    pub fn seconds(&self, now: Time) -> f64 {
        span(self.started, self.ended.unwrap_or(now))
    }
}

/// In seconds; nothing for what ends before it begins, as clocks may tell.
fn span(from: Time, to: Time) -> f64 {
    let seconds = (to.secs - from.secs) as f64;
    (seconds + (f64::from(to.nanos) - f64::from(from.nanos)) / 1e9).max(0.)
}

fn time(timestamp: &Timestamp) -> Time {
    Time {
        secs: timestamp.seconds,
        nanos: u32::try_from(timestamp.nanos).unwrap_or(0),
    }
}

fn count(steps: i32) -> u32 {
    u32::try_from(steps).unwrap_or(0)
}

/// As it is written on a command line.
fn short_image(name: &str) -> String {
    let short = name.strip_prefix("docker.io/").unwrap_or(name);
    short.strip_prefix("library/").unwrap_or(short).to_owned()
}

/// Where buildx writes what it knows of each build:
/// `refs/<builder>/<node>/<reference>`.
fn buildx_refs() -> Option<PathBuf> {
    let set = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    let buildx = match (set("BUILDX_CONFIG"), set("DOCKER_CONFIG")) {
        (Some(buildx), _) => PathBuf::from(buildx),
        (None, Some(docker)) => PathBuf::from(docker).join("buildx"),
        (None, None) => std::env::home_dir()?.join(".docker").join("buildx"),
    };
    Some(buildx.join("refs"))
}

fn local(refs: &Path, id: &str) -> Local {
    let folders = |path: &Path| {
        let entries = std::fs::read_dir(path).into_iter().flatten().flatten();
        entries.map(|entry| entry.path()).collect::<Vec<_>>()
    };
    let text = folders(refs)
        .iter()
        .flat_map(|builder| folders(builder))
        .find_map(|node| std::fs::read_to_string(node.join(id)).ok());
    let Some(Ok(value)) = text.map(|text| serde_json::from_str::<Value>(&text)) else {
        return Local::default();
    };
    // Elsewhere, such as a repository, it is a URL.
    let path = |key: &str| {
        let path = value[key].as_str().map(Path::new);
        let path = path.filter(|path| path.is_absolute());
        path.map(|path| path.display().to_string())
    };
    Local {
        folder: path("LocalPath"),
        file: path("DockerfilePath"),
    }
}

/// The builds as they are now, and then as they change.
pub(crate) struct History {
    builds: BTreeMap<String, Build>,
    refs: Option<PathBuf>,
}

impl History {
    /// Everything BuildKit remembers.
    pub fn read(engine: &Engine, open: impl FnOnce(Stopper)) -> io::Result<Self> {
        let mut history = Self {
            builds: BTreeMap::new(),
            refs: buildx_refs(),
        };
        let request = BuildHistoryRequest {
            early_exit: true,
            ..Default::default()
        };
        call(engine, "ListenBuildHistory", &request, open, |event| {
            history.take(&event);
            true
        })?;
        Ok(history)
    }

    /// Calls `changed` with all the builds on each change, until the
    /// connection ends or `changed` says that it is enough.
    pub fn follow(
        mut self,
        engine: &Engine,
        open: impl FnOnce(Stopper),
        mut changed: impl FnMut(Vec<Build>) -> bool,
    ) -> io::Result<()> {
        // It begins with everything again, so nothing falls in between.
        let request = BuildHistoryRequest::default();
        call(engine, "ListenBuildHistory", &request, open, |event| {
            !self.take(&event) || changed(self.list())
        })
    }

    /// The newest first.
    pub fn list(&self) -> Vec<Build> {
        let mut builds: Vec<_> = self.builds.values().cloned().collect();
        builds.sort_by_key(|build| std::cmp::Reverse(build.started));
        builds
    }

    /// Whether the event brought anything new.
    fn take(&mut self, event: &BuildHistoryEvent) -> bool {
        let Some(record) = &event.record else {
            return false;
        };
        if event.kind == EventType::Deleted as i32 {
            return self.builds.remove(&record.reference).is_some();
        }
        let known = self.builds.get(&record.reference);
        let known_folder = known.and_then(|build| Some((build.folder.clone()?, build)));
        let local = match (known_folder, &self.refs) {
            (Some((folder, build)), _) => Local {
                folder: Some(folder),
                file: build.file_path.clone(),
            },
            (None, Some(refs)) => local(refs, &record.reference),
            (None, None) => Local::default(),
        };
        match Build::read(record, local) {
            // The engine keeps some fifty, by itself.
            Some(_) if known.is_none() && self.builds.len() >= MOST_ITEMS => false,
            Some(build) if known != Some(&build) => {
                self.builds.insert(build.id.clone(), build);
                true
            }
            _ => false,
        }
    }
}

/// Forgets a build. The image it made and the cache stay.
pub(crate) fn remove(engine: &Engine, id: &str) -> io::Result<()> {
    let request = UpdateBuildHistoryRequest {
        reference: id.to_owned(),
        delete: true,
    };
    let done = |_: UpdateBuildHistoryResponse| true;
    let open = Mutex::new(None);
    let keep = |stopper| *open.lock().expect("never poisoned") = Some(stopper);
    call(engine, "UpdateBuildHistory", &request, keep, done)
}

/// A step of a build.
#[derive(Clone, Debug, Default)]
pub struct Step {
    id: String,
    pub name: String,
    pub started: Option<Time>,
    pub ended: Option<Time>,
    pub cached: bool,
    pub error: Option<String>,
    pub lines: VecDeque<LogLine>,
    partial: Lines,
}

impl Step {
    pub fn seconds(&self, now: Time) -> Option<f64> {
        Some(span(self.started?, self.ended.unwrap_or(now)))
    }
}

/// The steps of a build, as far as it is.
#[derive(Debug, Default)]
pub struct Progress {
    /// In the order they started, then those that wait.
    pub steps: Vec<Step>,
    /// Nothing more will come.
    pub ended: bool,
    /// Why nothing more comes, when the build did not end.
    pub problem: Option<String>,
}

impl Progress {
    /// Follows a build from its start, or repeats one that ended.
    pub(crate) fn follow(
        engine: &Engine,
        id: &str,
        open: impl FnOnce(Stopper),
        on: impl FnMut(StatusResponse) -> bool,
    ) -> io::Result<()> {
        let request = StatusRequest {
            reference: id.to_owned(),
        };
        call(engine, "Status", &request, open, on)
    }

    pub(crate) fn take(&mut self, news: StatusResponse) {
        for vertex in news.steps {
            let is_full = self.steps.len() >= MOST_ITEMS;
            let step = match self.steps.iter_mut().find(|step| step.id == vertex.digest) {
                Some(step) => step,
                None if is_full => continue,
                None => {
                    self.steps.push(Step {
                        id: vertex.digest,
                        ..Step::default()
                    });
                    self.steps.last_mut().expect("just pushed")
                }
            };
            step.name = marked(&vertex.name);
            step.cached |= vertex.cached;
            // Some start more than once: from the first start to the last end.
            if step.started.is_none() {
                step.started = vertex.started.as_ref().map(time);
            }
            step.ended = vertex.completed.as_ref().map(time);
            step.error = Some(marked(&vertex.error)).filter(|error| !error.is_empty());
        }
        self.steps.sort_by(|one, other| {
            let started = |step: &Step| (step.started.is_none(), step.started);
            started(one).cmp(&started(other)).then_with(|| {
                let waits = one.started.is_none();
                let order = || crate::show::natural(&one.name, &other.name);
                if waits {
                    order()
                } else {
                    std::cmp::Ordering::Equal
                }
            })
        });
        for log in news.logs {
            let Some(step) = self.steps.iter_mut().find(|step| step.id == log.vertex) else {
                continue;
            };
            step.lines
                .extend(step.partial.push(log.stream == 2, &log.text));
            let extra = step.lines.len().saturating_sub(MOST_LINES);
            step.lines.drain(..extra);
        }
    }

    pub(crate) fn end(&mut self, ended: io::Result<()>) {
        for step in &mut self.steps {
            step.lines
                .extend(std::mem::take(&mut step.partial).finish());
        }
        self.ended = true;
        self.problem = ended.err().map(|error| error.to_string());
    }
}

#[cfg(test)]
mod tests {
    use crate::buildkit::messages::{Exporter, Failure, Vertex, VertexLog};

    use super::*;

    fn at(seconds: i64) -> Option<Timestamp> {
        Some(Timestamp { seconds, nanos: 0 })
    }

    fn record(attributes: &[(&str, &str)], images: &str) -> BuildHistoryRecord {
        BuildHistoryRecord {
            reference: "5kh7taspxao3v46p3utb6csgx".into(),
            attributes: attributes
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
            exporters: vec![Exporter {
                kind: "image".into(),
                attributes: [("name".to_owned(), images.to_owned())].into(),
            }],
            created_at: at(100),
            total_steps: 7,
            cached_steps: 2,
            ..Default::default()
        }
    }

    #[test]
    fn a_build_and_its_names() {
        let images = "docker.io/library/shop:1,docker.io/ana/shop:1,ghcr.io/ana/shop:1";
        let mut one = record(&[("build-arg:A", "b"), ("filename", "Dockerfile")], images);
        let build = |record: &BuildHistoryRecord, folder: Option<&str>| {
            let folder = folder.map(str::to_owned);
            Build::read(record, Local { folder, file: None }).unwrap()
        };
        let running = build(&one, Some("/src/shop"));
        assert_eq!(
            running.images,
            ["shop:1", "ana/shop:1", "ghcr.io/ana/shop:1"]
        );
        assert_eq!(
            (running.name(), &running.state),
            ("shop:1".into(), &BuildState::Running)
        );
        assert_eq!(running.arguments["A"], "b");
        let later = Time {
            secs: 103,
            nanos: 500_000_000,
        };
        assert_eq!(running.seconds(later), 3.5);

        one.completed_at = at(102);
        assert_eq!(build(&one, None).state, BuildState::Done);
        assert_eq!(build(&one, None).seconds(later), 2.);
        let mut failure = Failure {
            code: 1,
            message: "context canceled".into(),
        };
        one.error = Some(failure.clone());
        assert_eq!(build(&one, None).state, BuildState::Cancelled);
        failure.code = 2;
        one.error = Some(failure);
        assert_eq!(
            build(&one, None).state,
            BuildState::Failed("context canceled".into())
        );

        // What it was given is not in what went wrong.
        let given = [
            ("build-arg:B", "s3cr3t"),
            ("label:a", "b"),
            ("context:x", "y"),
        ];
        let mut wrong = record(&given, "");
        wrong.error = Some(Failure {
            code: 2,
            message: "\"/s3cr3t\": not found".into(),
        });
        let wrong = build(&wrong, None);
        assert_eq!(
            wrong.state,
            BuildState::Failed("\"/•••\": not found".into())
        );
        assert!(wrong.has_contexts && wrong.labels["a"] == "b");

        // Without an image.
        let bare = record(&[("filename", "api.Dockerfile"), ("target", "")], "");
        assert_eq!(
            build(&bare, Some("/src/shop")).name(),
            "shop/api.Dockerfile"
        );
        assert_eq!(build(&bare, None).target, None);
        assert_eq!(build(&record(&[], ""), None).name(), "5kh7taspxao3");
        let git = [
            ("vcs:source", "https://github.com/ana/shop"),
            ("vcs:revision", "abc"),
        ];
        assert_eq!(
            build(&record(&git, ""), None).source.as_deref(),
            Some("https://github.com/ana/shop at abc")
        );
    }

    #[test]
    fn a_history_that_changes() {
        let mut history = History {
            builds: BTreeMap::new(),
            refs: None,
        };
        let event = |kind: EventType, record: &BuildHistoryRecord| BuildHistoryEvent {
            kind: kind as i32,
            record: Some(record.clone()),
        };
        let mut one = record(&[], "one");
        let mut two = record(&[], "two");
        two.reference = "two".into();
        two.created_at = at(200);
        assert!(history.take(&event(EventType::Started, &one)));
        assert!(
            !history.take(&event(EventType::Started, &one)),
            "nothing new"
        );
        assert!(history.take(&event(EventType::Started, &two)));
        one.completed_at = at(300);
        assert!(history.take(&event(EventType::Complete, &one)));
        let names =
            |history: &History| -> Vec<_> { history.list().iter().map(Build::name).collect() };
        assert_eq!(names(&history), ["two", "one"]);
        assert!(history.take(&event(EventType::Deleted, &two)));
        assert_eq!(names(&history), ["one"]);
    }

    #[test]
    fn steps_in_the_order_they_run() {
        let vertex = |digest: &str, name: &str, started: i64, ended: i64| Vertex {
            digest: digest.into(),
            name: name.into(),
            started: at(started).filter(|_| started > 0),
            completed: at(ended).filter(|_| ended > 0),
            ..Vertex::default()
        };
        let log = |digest: &str, stream: i64, text: &str| VertexLog {
            vertex: digest.into(),
            stream,
            text: text.into(),
            timestamp: None,
        };
        let mut progress = Progress::default();
        progress.take(StatusResponse {
            steps: vec![
                vertex("c", "[3/3] RUN make", 0, 0),
                vertex("b", "[2/3] RUN fetch", 0, 0),
                vertex("a", "[1/3] FROM busybox", 10, 0),
            ],
            logs: Vec::new(),
        });
        let names = |progress: &Progress| -> Vec<_> {
            progress
                .steps
                .iter()
                .map(|step| step.name[..5].to_owned())
                .collect()
        };
        assert_eq!(names(&progress), ["[1/3]", "[2/3]", "[3/3]"]);
        // Parallel stages start in any order, and a step may start again.
        progress.take(StatusResponse {
            steps: vec![
                vertex("c", "[3/3] RUN make", 11, 0),
                vertex("a", "[1/3] FROM busybox", 12, 15),
            ],
            logs: vec![log("c", 1, "2026-12-21T10:00:00Z go"), log("c", 2, "bad\n")],
        });
        assert_eq!(names(&progress), ["[1/3]", "[3/3]", "[2/3]"]);
        assert_eq!(progress.steps[0].seconds(Time::default()), Some(5.));
        let texts = |progress: &Progress| -> Vec<_> {
            let lines = progress.steps[1].lines.iter();
            lines
                .map(|line| (line.text.clone(), line.is_error))
                .collect()
        };
        assert_eq!(texts(&progress), [("bad".to_owned(), true)]);
        progress.end(Ok(()));
        assert_eq!(
            texts(&progress)[1],
            ("2026-12-21T10:00:00Z go".to_owned(), false),
            "a time at the start is the program's own"
        );
        assert!(progress.ended && progress.problem.is_none());
    }

    #[test]
    fn the_folder_from_buildx() {
        let refs = std::env::temp_dir().join(format!("hidecore-refs-{}", std::process::id()));
        let node = refs.join("default").join("default");
        std::fs::create_dir_all(&node).unwrap();
        let folder = std::env::temp_dir().display().to_string();
        let written = serde_json::json!({ "Target": "default", "LocalPath": folder }).to_string();
        std::fs::write(node.join("one"), written).unwrap();
        std::fs::write(
            node.join("url"),
            r#"{"LocalPath":"https://github.com/ana/shop"}"#,
        )
        .unwrap();
        assert_eq!(local(&refs, "one").folder, Some(folder));
        assert_eq!(local(&refs, "url"), Local::default());
        assert_eq!(local(&refs, "none"), Local::default());
        std::fs::remove_dir_all(refs).unwrap();
    }
}
