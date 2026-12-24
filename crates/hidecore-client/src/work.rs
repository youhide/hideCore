//! Work that takes time, such as a pull, a build or the start of a project: on a thread
//! of its own, with its progress and its output told as they come, until it ends or is
//! stopped.
//!
//! A job gets a [`Worker`], tells it how it goes, and has it run what can be stopped: a
//! program with [`Worker::run`], or one of Docker's answers with [`Worker::follow`].

use std::collections::BTreeMap;
use std::io::{self, BufReader, Read};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::answer::{self, MOST_ITEMS, marked, shown};
use crate::docker::{Body, Stopper};
use crate::logs::{Lines, LogLine};

/// Between two words about how much is done.
const TELL: Duration = Duration::from_millis(100);

/// How long a program that was asked to stop has to clean up.
const GRACE: Duration = Duration::from_secs(10);

/// How often to look whether a program that said its last word has ended.
const LOOK: Duration = Duration::from_millis(20);

#[derive(Debug)]
pub enum News {
    /// What it is at now, in a few words. How much was done before is about something else.
    Step(String),
    Part(Part),
    Lines(Vec<LogLine>),
    /// The last one. Stopped, the error's kind is [`io::ErrorKind::Interrupted`].
    Ended(io::Result<()>),
}

/// How much is done of what is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Bytes { done: u64, total: u64 },
    Items { done: u64, total: u64 },
}

/// Work under way. Dropping it stops it.
pub struct Working {
    shared: Arc<Shared>,
}

impl Working {
    /// Asks it to stop. It has ended once [`News::Ended`] says so.
    pub fn stop(&self) {
        self.shared.stop();
    }
}

impl Drop for Working {
    fn drop(&mut self) {
        self.shared.stop();
    }
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    stopped: bool,
    /// Ends what it waits for now.
    end: Option<End>,
}

type End = Box<dyn FnOnce() + Send>;

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("never poisoned")
    }

    fn stop(&self) {
        let mut state = self.state();
        if std::mem::replace(&mut state.stopped, true) {
            return;
        }
        if let Some(end) = state.end.take() {
            end();
        }
    }

    /// Notes what a stop has to end, unless there was one already.
    fn wait_for(&self, end: End) -> io::Result<()> {
        let mut state = self.state();
        if state.stopped {
            end();
            return Err(io::ErrorKind::Interrupted.into());
        }
        // One after the other: what it waited for before has ended.
        state.end = Some(end);
        Ok(())
    }
}

/// A program, and all it started.
struct Program {
    child: Child,
    /// Whether it was waited for: its number may be another's since.
    is_gone: bool,
    /// It and all that it started.
    #[cfg(windows)]
    job: hidecore_platform::windows::Job,
}

impl Program {
    /// Asks it to stop, and sees to it that it does.
    fn end(program: Arc<Mutex<Self>>) {
        program.lock().expect("never poisoned").ask_to_stop();
        thread::spawn(move || {
            let deadline = Instant::now() + GRACE;
            while !program.lock().expect("never poisoned").is_over() && Instant::now() < deadline {
                thread::sleep(LOOK);
            }
            // Also what it left behind, which may hold its output open for ever.
            program.lock().expect("never poisoned").kill();
        });
    }

    fn wait(program: &Mutex<Self>) -> io::Result<ExitStatus> {
        loop {
            // Not held while waiting: a stop needs it.
            let mut held = program.lock().expect("never poisoned");
            if let Some(status) = held.child.try_wait()? {
                held.is_gone = true;
                return Ok(status);
            }
            drop(held);
            thread::sleep(LOOK);
        }
    }

    /// Whether it has ended. It is not waited for here, so that its number stays its own.
    #[cfg(unix)]
    fn is_over(&self) -> bool {
        use rustix::process::{Pid, WaitId, WaitIdOptions, waitid};
        let looking = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG;
        let ended = || waitid(WaitId::Pid(Pid::from_child(&self.child)), looking);
        self.is_gone || !matches!(ended(), Ok(None))
    }

    #[cfg(unix)]
    fn signal(&self, signal: rustix::process::Signal) {
        if !self.is_gone {
            let group = rustix::process::Pid::from_child(&self.child);
            let _ = rustix::process::kill_process_group(group, signal);
        }
    }

    #[cfg(unix)]
    fn ask_to_stop(&mut self) {
        // Not `INT`: a script that started the app in its background has that ignored, and
        // so has all that the app starts.
        self.signal(rustix::process::Signal::TERM);
    }

    #[cfg(unix)]
    fn kill(&mut self) {
        self.signal(rustix::process::Signal::KILL);
    }

    #[cfg(windows)]
    fn is_over(&mut self) -> bool {
        self.is_gone || !matches!(self.child.try_wait(), Ok(None))
    }

    /// Windows has no word for it that a program without a window hears.
    #[cfg(windows)]
    fn ask_to_stop(&mut self) {
        self.kill();
    }

    #[cfg(windows)]
    fn kill(&mut self) {
        let _ = self.job.end();
    }
}

/// Begins `job` on a thread of its own. `on` hears from it there.
pub fn begin(
    job: impl FnOnce(&Worker) -> io::Result<()> + Send + 'static,
    on: impl FnMut(News) + Send + 'static,
) -> Working {
    let shared = Arc::new(Shared::default());
    let worker = Worker {
        shared: shared.clone(),
        on: Mutex::new(Box::new(on)),
        told: Mutex::new(None),
    };
    thread::Builder::new()
        .name("work".into())
        .spawn(move || {
            let mut result = job(&worker);
            if result.is_err() && worker.is_stopped() {
                result = Err(io::ErrorKind::Interrupted.into());
            }
            worker.tell(News::Ended(result));
        })
        .expect("the system starts a thread");
    Working { shared }
}

/// What a job tells how it goes, and what runs for it.
pub struct Worker {
    shared: Arc<Shared>,
    on: Mutex<Box<dyn FnMut(News) + Send>>,
    /// When it was last told how much is done.
    told: Mutex<Option<Instant>>,
}

impl Worker {
    fn tell(&self, news: News) {
        (self.on.lock().expect("never poisoned"))(news);
    }

    /// Whether the user stopped it: a job of many small parts asks between two.
    pub fn is_stopped(&self) -> bool {
        self.shared.state().stopped
    }

    /// Says what it is at now.
    pub fn step(&self, text: impl Into<String>) {
        *self.told.lock().expect("never poisoned") = None;
        self.tell(News::Step(text.into()));
    }

    /// Says how much is done. Not every word is passed on, but the last one is.
    pub fn part(&self, part: Part) {
        let (Part::Bytes { done, total } | Part::Items { done, total }) = part;
        let mut told = self.told.lock().expect("never poisoned");
        if done < total && told.is_some_and(|told| told.elapsed() < TELL) {
            return;
        }
        *told = Some(Instant::now());
        drop(told);
        self.tell(News::Part(part));
    }

    /// Adds a line to its output.
    pub fn say(&self, text: impl Into<String>) {
        self.tell(News::Lines(vec![LogLine {
            text: text.into(),
            time: None,
            is_error: false,
            source: "".into(),
        }]));
    }

    /// Runs a program to its end, with what it writes as output. A stop interrupts it and
    /// all it started, as Control-C does. Why it failed is its own last word.
    ///
    /// The command is never told of, here or in a log: a secret may be in it.
    pub fn run(&self, command: &mut Command) -> io::Result<()> {
        self.run_heard(command, |_| true)
    }

    /// [`Self::run`], with each line given to `hear` before anybody else has it. It may
    /// tell from it how much is done, change it, or say that it is no output.
    pub fn run_heard(
        &self,
        command: &mut Command,
        hear: impl Fn(&mut LogLine) -> bool + Sync,
    ) -> io::Result<()> {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(command, 0);
        #[cfg(not(windows))]
        let mut child = command.spawn()?;
        #[cfg(windows)]
        let (mut child, job) = hidecore_platform::windows::Job::start(command)?;
        let out = child.stdout.take().expect("piped");
        let errors = child.stderr.take().expect("piped");
        let program = Arc::new(Mutex::new(Program {
            child,
            is_gone: false,
            #[cfg(windows)]
            job,
        }));
        let waits = {
            let program = program.clone();
            self.shared
                .wait_for(Box::new(move || Program::end(program)))
        };
        let last = thread::scope(|scope| {
            let errors = scope.spawn(|| self.read(errors, true, &hear));
            let _ = self.read(out, false, &hear);
            errors.join().expect("only reads")
        });
        let status = Program::wait(&program)?;
        waits?;
        if status.success() {
            return Ok(());
        }
        let last = last.filter(|last| !last.is_empty());
        Err(io::Error::other(last.unwrap_or_else(|| ended_as(status))))
    }

    /// Passes on what a program writes, and returns the last of it that is not empty.
    fn read(
        &self,
        mut from: impl Read,
        is_error: bool,
        hear: &impl Fn(&mut LogLine) -> bool,
    ) -> Option<String> {
        let mut lines = Lines::default();
        let mut last = None;
        let mut add = |mut new: Vec<LogLine>| {
            new.retain_mut(hear);
            let mut texts = new.iter().rev().map(|line| line.text.trim());
            if let Some(text) = texts.find(|text| !text.is_empty()) {
                last = Some(text.to_owned());
            }
            if !new.is_empty() {
                self.tell(News::Lines(new));
            }
        };
        let mut buffer = [0; 16 * 1024];
        loop {
            match from.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => add(lines.push(is_error, &buffer[..read])),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        add(lines.finish());
        last
    }

    /// Has a stop end a connection to Docker, which is what the job waits for now.
    pub fn hold(&self, stopper: Stopper) -> io::Result<()> {
        self.shared.wait_for(Box::new(move || drop(stopper)))
    }

    /// Follows one of Docker's answers that goes on in lines of JSON, as those of a pull,
    /// a push and a load do: how much of all layers is there, and what else it says as
    /// output. A stop ends the connection, and Docker gives up with it.
    pub fn follow(&self, answer: Body) -> io::Result<()> {
        self.hold(answer.stopper()?)?;
        self.follow_held(answer)
    }

    /// [`Self::follow`], for an answer whose connection a stop ends already: to
    /// [hold](Self::hold) it twice would end it.
    pub(crate) fn follow_held(&self, answer: Body) -> io::Result<()> {
        let mut layers = Layers::default();
        for line in answer::lines(BufReader::new(answer)) {
            let line = line?;
            let Ok(message) = serde_json::from_slice::<Value>(&line) else {
                continue;
            };
            if let Some(error) = message["error"].as_str() {
                return Err(io::Error::other(shown(error)));
            }
            match layers.take(&message) {
                Heard::Part(part) => self.part(part),
                Heard::Line(line) => self.say(line),
                Heard::Nothing => {}
            }
        }
        // The end of a connection that a stop cut may look like the end of the answer.
        if self.is_stopped() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        Ok(())
    }
}

/// What came of each layer, and how large it is.
#[derive(Default)]
struct Layers(BTreeMap<String, (u64, u64)>);

#[derive(Debug, PartialEq, Eq)]
enum Heard {
    Part(Part),
    Line(String),
    Nothing,
}

impl Layers {
    fn take(&mut self, message: &Value) -> Heard {
        // What a build or a load says, with its own line ends.
        if let Some(text) = message["stream"].as_str() {
            let text = text.trim_end();
            return if text.is_empty() {
                Heard::Nothing
            } else {
                Heard::Line(marked(text))
            };
        }
        let Some(status) = message["status"].as_str() else {
            return Heard::Nothing;
        };
        let id = shown(message["id"].as_str().unwrap_or_default());
        let detail = &message["progressDetail"];
        if let (Some(done), total) = (detail["current"].as_u64(), detail["total"].as_u64()) {
            // Unpacking counts again, or in seconds: the layer is there.
            if let Some(total) = total.filter(|total| {
                *total > 0 && matches!(status, "Downloading" | "Pushing" | "Uploading")
            }) {
                if self.0.len() < MOST_ITEMS || self.0.contains_key(&id) {
                    self.0.insert(id, (done.min(total), total));
                }
                return self.part();
            }
            return Heard::Nothing;
        }
        if let Some((done, total)) = self.0.get_mut(&id)
            && matches!(status, "Download complete" | "Pull complete" | "Pushed")
        {
            *done = *total;
        }
        // Each layer says so several times on its way.
        if matches!(
            status,
            "Waiting" | "Preparing" | "Verifying Checksum" | "Download complete"
        ) {
            return self.part();
        }
        Heard::Line(if id.is_empty() {
            marked(status)
        } else {
            format!("{id}: {}", marked(status))
        })
    }

    fn part(&self) -> Heard {
        if self.0.is_empty() {
            return Heard::Nothing;
        }
        let sum = |of: fn(&(u64, u64)) -> u64| self.0.values().map(of).sum();
        Heard::Part(Part::Bytes {
            done: sum(|(done, _)| *done),
            total: sum(|(_, total)| *total),
        })
    }
}

fn ended_as(status: ExitStatus) -> String {
    match status.code() {
        Some(code) => format!("it ended with exit code {code}"),
        None => "something killed it".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{self, Receiver};

    use serde_json::json;

    use super::*;

    #[test]
    fn layers_add_up_and_the_rest_is_output() {
        let mut layers = Layers::default();
        let layer = |id: &str, status: &str, done: u64, total: u64| json!({ "id": id, "status": status, "progressDetail": { "current": done, "total": total } });
        let mut hear = |message: Value| layers.take(&message);
        let part = |done, total| Heard::Part(Part::Bytes { done, total });
        assert_eq!(
            hear(json!({ "id": "stable", "status": "Pulling from library/nginx" })),
            Heard::Line("stable: Pulling from library/nginx".into())
        );
        assert_eq!(hear(layer("a", "Downloading", 10, 100)), part(10, 100));
        assert_eq!(hear(layer("b", "Downloading", 5, 50)), part(15, 150));
        assert_eq!(
            hear(json!({ "id": "a", "status": "Download complete", "progressDetail": {} })),
            part(105, 150)
        );
        assert_eq!(hear(layer("a", "Extracting", 1, 0)), Heard::Nothing);
        assert_eq!(hear(layer("a", "Extracting", 1, 100)), Heard::Nothing);
        assert_eq!(
            hear(json!({ "status": "Digest: sha256:1" })),
            Heard::Line("Digest: sha256:1".into())
        );
        assert_eq!(
            hear(json!({ "stream": "Loaded image: it\n" })),
            Heard::Line("Loaded image: it".into())
        );
        assert_eq!(hear(json!({ "stream": "\n" })), Heard::Nothing);
    }

    fn start(
        job: impl FnOnce(&Worker) -> io::Result<()> + Send + 'static,
    ) -> (Working, Receiver<News>) {
        let (tell, told) = mpsc::channel();
        let working = begin(job, move |news| {
            let _ = tell.send(news);
        });
        (working, told)
    }

    /// What it wrote until it ended, and how it did.
    fn end(told: &Receiver<News>) -> (Vec<String>, io::Result<()>) {
        let mut texts = Vec::new();
        loop {
            match told.recv_timeout(Duration::from_secs(20)).expect("it ends") {
                News::Lines(lines) => texts.extend(lines.into_iter().map(|line| line.text)),
                News::Ended(result) => return (texts, result),
                News::Step(_) | News::Part(_) => {}
            }
        }
    }

    #[test]
    fn the_last_word_on_how_much_is_passed_on() {
        let (_working, told) = start(|worker| {
            (0..=1000).for_each(|done| worker.part(Part::Items { done, total: 1000 }));
            Ok(())
        });
        let mut parts = Vec::new();
        while let Ok(News::Part(part)) = told.recv() {
            parts.push(part);
        }
        assert!(parts.len() < 100, "{}", parts.len());
        let all = Part::Items {
            done: 1000,
            total: 1000,
        };
        assert_eq!(parts.last(), Some(&all));
    }

    #[cfg(unix)]
    fn script(text: &'static str) -> (Working, Receiver<News>) {
        start(move |worker| worker.run(Command::new("sh").args(["-c", text])))
    }

    #[cfg(windows)]
    fn script(text: &'static str) -> (Working, Receiver<News>) {
        start(move |worker| worker.run(Command::new("cmd").args(["/D", "/C", text])))
    }

    #[cfg(windows)]
    #[test]
    fn a_program_tells_its_output_and_why_it_failed() {
        let (_working, told) = script("echo one& echo two");
        let (texts, result) = end(&told);
        assert_eq!(texts, ["one", "two"]);
        assert!(result.is_ok());

        let (_working, told) = script("echo fine& echo no such service: web>&2& exit 14");
        let (texts, result) = end(&told);
        assert_eq!(texts.len(), 2);
        assert_eq!(result.unwrap_err().to_string(), "no such service: web");

        let (_working, told) = script("exit 3");
        let error = end(&told).1.unwrap_err().to_string();
        assert_eq!(error, "it ended with exit code 3");
    }

    #[cfg(windows)]
    #[test]
    fn a_stop_reaches_all_that_a_program_started() {
        // What `cmd` starts has the output, too, which ends only with the last who has it.
        let (working, told) = script("echo ready& ping -n 1000 127.0.0.1 >nul");
        let News::Lines(lines) = told.recv_timeout(Duration::from_secs(20)).unwrap() else {
            panic!("it writes first");
        };
        assert_eq!(lines[0].text, "ready");
        // Until `ping` is there.
        thread::sleep(Duration::from_millis(500));
        working.stop();
        let result = end(&told).1;
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
    }

    #[cfg(unix)]
    #[test]
    fn a_program_tells_its_output_and_why_it_failed() {
        let (_working, told) = script("echo one; echo two");
        let (texts, result) = end(&told);
        assert_eq!(texts, ["one", "two"]);
        assert!(result.is_ok());

        let (_working, told) = script("echo fine; echo 'no such service: web' >&2; exit 14");
        let (texts, result) = end(&told);
        assert_eq!(texts.len(), 2);
        assert_eq!(result.unwrap_err().to_string(), "no such service: web");

        let (_working, told) = script("exit 3");
        let error = end(&told).1.unwrap_err().to_string();
        assert_eq!(error, "it ended with exit code 3");
    }

    #[cfg(unix)]
    #[test]
    fn what_it_writes_is_heard_before_it_is_told() {
        let (_working, told) = start(|worker| {
            let text = "echo waiting; echo 'the key is abc'; echo 'no abc' >&2; exit 1";
            worker.run_heard(Command::new("sh").args(["-c", text]), |line| {
                line.text = line.text.replace("abc", "…");
                line.text != "waiting"
            })
        });
        let (mut texts, result) = end(&told);
        texts.sort();
        assert_eq!(texts, ["no …", "the key is …"]);
        assert_eq!(result.unwrap_err().to_string(), "no …");
    }

    #[cfg(unix)]
    #[test]
    fn a_stop_reaches_all_that_a_program_started() {
        // It cleans up, as Compose does, and waits for a program of its own.
        let text = "trap 'echo cleaned; exit 1' TERM; echo ready; sleep 1000 & wait";
        let (working, told) = script(text);
        let News::Lines(lines) = told.recv_timeout(Duration::from_secs(20)).unwrap() else {
            panic!("it writes first");
        };
        assert_eq!(lines[0].text, "ready");
        working.stop();
        let (texts, result) = end(&told);
        assert_eq!(texts, ["cleaned"]);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn stopped_before_it_began_nothing_goes_on() {
        let (tell, told) = mpsc::channel::<()>();
        let (working, news) = start(move |worker| {
            let _ = told.recv();
            #[cfg(unix)]
            return worker.run(Command::new("sleep").arg("1000"));
            #[cfg(windows)]
            worker.run(Command::new("ping").args(["-n", "1000", "127.0.0.1"]))
        });
        working.stop();
        drop(tell);
        let kind = end(&news).1.unwrap_err().kind();
        assert_eq!(kind, io::ErrorKind::Interrupted);
    }
}
