//! What the user hears of while they look at something else, as the system's notifications
//! (ADR 0049). hideTerm and hideGit send theirs by the same rules.
//!
//! [`Notifier`] knows what is news. [`system`] shows it.

mod burst;
mod system;

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::channel::mpsc::{self, UnboundedSender};
use gpui::{App, Context, Entity, Global, SharedString, Task};
use hidecore_client::config;
use hidecore_client::live::{Fall, Snapshot};
use hidecore_core::config::NotificationsConfig;
use hidecore_core::model::{EngineState, Fell};
use hidecore_core::paths::Paths;
use hidecore_core::room::RoomLeft;

use crate::daemon::Start;
use crate::remembered::Remembered;
use crate::store::{Store, WorkOver};
use crate::updates::Updates;
use crate::window::{self, Section};
use crate::{menu_bar, shown};
use burst::{Burst, Held};
use system::Sent;

/// The longest title and body, in characters.
const MOST_TITLE: usize = 120;
const MOST_BODY: usize = 500;

/// How many are remembered for their click, the newest.
const MOST_SENT: usize = 256;

/// A container that falls again before it stayed up for so long is not told of again.
const STAYED_UP: Duration = Duration::from_secs(5 * 60);

/// Work that was over before is not worth a word: whoever asked for it still waits there.
const LONG: Duration = Duration::from_secs(10);

/// The system starts hideCore again when it ended badly. One that is back by then was not
/// missed.
const COMES_BACK: Duration = Duration::from_secs(15);

/// What a notification is about, which a click on it opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum About {
    /// By its ID.
    Container(String),
    Containers,
    /// The room on this computer's disk.
    Disk,
    Engine,
    Update,
    /// Work of the page of this kind of item.
    Work(&'static str),
    Nothing,
}

/// What it tells, as the settings turn it on and off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Container,
    Disk,
    Engine,
    Update,
    Task,
}

impl Kind {
    fn is_wanted(self, config: &NotificationsConfig) -> bool {
        match self {
            Self::Container => config.containers,
            Self::Disk => config.disk,
            Self::Engine => config.engine,
            Self::Update => config.updates,
            Self::Task => config.tasks,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Note {
    title: String,
    /// Which one it is, then the rest, a line each.
    body: String,
    about: About,
}

impl Note {
    fn of(held: Held<Self>) -> Self {
        match held {
            Held::One(note) => note,
            Held::Many(count, last) => {
                let which = last.body.lines().next().unwrap_or_default();
                Self {
                    title: format!("{count} more notifications"),
                    body: format!("The last one: {}\n{which}", last.title),
                    about: match last.about {
                        About::Container(_) => About::Containers,
                        about => about,
                    },
                }
            }
        }
    }
}

struct Sending {
    /// Tells this run's from an earlier one's, which may still be on the screen.
    run: String,
    count: u64,
    /// What those sent are about, by their tags.
    about: VecDeque<(String, About)>,
    clicked: UnboundedSender<String>,
}

impl Global for Sending {}

/// Gets ready to send, and to answer clicks. For when the app starts.
pub fn init(cx: &mut App) {
    let (clicked, mut clicks) = mpsc::unbounded::<String>();
    system::listen(clicked.clone());
    let began = std::time::SystemTime::UNIX_EPOCH.elapsed();
    cx.set_global(Sending {
        run: format!("{:x}", began.unwrap_or_default().as_nanos()),
        count: 0,
        about: VecDeque::new(),
        clicked,
    });
    cx.spawn(async move |cx| {
        while let Some(tag) = clicks.next().await {
            cx.update(|cx| {
                let about = cx.global::<Sending>().about(&tag);
                menu_bar::show_window(cx);
                // One of an earlier run brings the app, and no more.
                if let Some(about) = about {
                    window::show_what(about, cx);
                }
            });
        }
    })
    .detach();
}

impl Sending {
    /// Two with the same tag would take each other's place.
    fn tag(&mut self, about: About) -> String {
        let tag = format!("{}/{}", self.run, self.count);
        self.count += 1;
        self.about.push_back((tag.clone(), about));
        if self.about.len() > MOST_SENT {
            self.about.pop_front();
        }
        tag
    }

    fn about(&self, tag: &str) -> Option<About> {
        let sent = self.about.iter().find(|(one, _)| one == tag)?;
        Some(sent.1.clone())
    }
}

fn send(note: Note, sound: bool, cx: &mut App) {
    // There is none in a test, which must not show anything on the screen.
    if !cx.has_global::<Sending>() {
        return;
    }
    let sending = cx.global_mut::<Sending>();
    let sent = Sent {
        tag: sending.tag(note.about),
        title: clean(&note.title, MOST_TITLE).replace('\n', " "),
        body: clean(&note.body, MOST_BODY),
        sound,
    };
    let clicked = sending.clicked.clone();
    cx.background_executor()
        .spawn(async move { system::send(sent, clicked) })
        .detach();
}

/// Sends one to see how they look, at once and whatever shows now.
pub fn send_test(sound: bool, cx: &mut App) {
    let note = Note {
        title: "Test notification".into(),
        body: "This is how hideCore's notifications look and sound.".into(),
        about: About::Nothing,
    };
    send(note, sound, cx);
}

/// `text` as it can be shown: programs wrote some of it. Without control characters and the
/// marks that turn the direction of what follows, and no longer than `most` characters.
fn clean(text: &str, most: usize) -> String {
    let mut shown: String = text
        .trim()
        .chars()
        .map(|c| if c == '\t' { ' ' } else { c })
        .filter(|c| *c == '\n' || !c.is_control())
        .filter(|c| {
            !matches!(
                c,
                '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
            )
        })
        .take(most + 1)
        .collect();
    if let Some((end, _)) = shown.char_indices().nth(most) {
        shown.truncate(end);
        shown.push('…');
    }
    shown
}

/// `42 s`, `3 min 5 s`, `1 h 2 min`.
fn how_long(time: Duration) -> String {
    let seconds = time.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    match (hours, minutes) {
        (0, 0) => format!("{seconds} s"),
        (0, _) if seconds == 0 => format!("{minutes} min"),
        (0, _) => format!("{minutes} min {seconds} s"),
        (_, 0) => format!("{hours} h"),
        _ => format!("{hours} h {minutes} min"),
    }
}

/// What there was at the last look, to tell what is new.
#[derive(Default)]
struct Watch {
    /// The number of the last container that fell.
    fall: u64,
    /// When each fell last, by its name: a new one may take its place.
    fell: HashMap<String, Instant>,
    room: RoomLeft,
    engine: Option<EngineState>,
    engine_fell: Option<Fell>,
    could_not_start: Option<String>,
}

/// What a look found.
#[derive(Default)]
struct Found {
    notes: Vec<(Kind, Note)>,
    /// hideCore is gone and did not say why: it may be back soon.
    gone: bool,
}

impl Watch {
    fn look(&mut self, snapshot: &Snapshot, start: &Start, now: Instant) -> Found {
        let mut found = Found::default();
        self.look_at_falls(&snapshot.falls, now, &mut found);

        // Without hideCore nobody measures.
        if snapshot.engine.is_some() {
            let before = std::mem::replace(&mut self.room, snapshot.room);
            let title = match (before, snapshot.room) {
                (RoomLeft::Enough, RoomLeft::Little) => Some("The disk is nearly full"),
                (RoomLeft::Enough | RoomLeft::Little, RoomLeft::None) => {
                    Some("The disk is full, and Docker is paused")
                }
                _ => None,
            };
            if let (Some(title), Some(text)) = (title, snapshot.room.text()) {
                found.push(Kind::Disk, title, text, About::Disk);
            }
        }

        if snapshot.engine.is_some() && self.engine_fell != snapshot.fell {
            self.engine_fell = snapshot.fell.clone();
            match &snapshot.fell {
                Some(Fell::Ended) => found.push(
                    Kind::Engine,
                    "Docker stopped",
                    "hideCore's Linux ended by itself. It starts again when it is used.",
                    About::Engine,
                ),
                Some(Fell::DidNotStart(why)) => {
                    found.push(Kind::Engine, "Docker could not start", why, About::Engine);
                }
                None => {}
            }
        }
        let problem = match start {
            Start::Failed(problem) => Some(problem.text.to_string()),
            _ => None,
        };
        if self.could_not_start != problem {
            self.could_not_start = problem;
            if let Some(why) = &self.could_not_start {
                found.push(Kind::Engine, "hideCore could not start", why, About::Engine);
            }
        }
        let before = std::mem::replace(&mut self.engine, snapshot.engine);
        let ran = matches!(
            before,
            Some(EngineState::Starting | EngineState::Running | EngineState::Frozen)
        );
        // Asked to end, the engine stops first. What this app restarts it knows of.
        found.gone = ran && snapshot.engine.is_none() && *start != Start::Going;
        found
    }

    fn look_at_falls(&mut self, falls: &[Fall], now: Instant, found: &mut Found) {
        for fall in falls.iter().filter(|fall| fall.number > self.fall) {
            let before = self.fell.insert(fall.name.clone(), now);
            if before.is_some_and(|before| now.saturating_duration_since(before) < STAYED_UP) {
                continue;
            }
            let how = if fall.out_of_memory {
                "It ran out of memory".to_owned()
            } else {
                format!("Exit code {}", fall.code)
            };
            found.push(
                Kind::Container,
                "A container ended with an error",
                &format!("{}\n{how}", fall.name),
                About::Container(fall.id.clone()),
            );
        }
        self.fall = falls.last().map_or(self.fall, |last| last.number);
        self.fell
            .retain(|_, fell| now.saturating_duration_since(*fell) < STAYED_UP);
    }
}

impl Found {
    fn push(&mut self, kind: Kind, title: &str, body: &str, about: About) {
        let note = Note {
            title: title.to_owned(),
            body: body.to_owned(),
            about,
        };
        self.notes.push((kind, note));
    }
}

/// Follows this computer's engine and the app, and sends what is news.
pub struct Notifier {
    store: Entity<Store>,
    updates: Entity<Updates>,
    watch: Watch,
    burst: Burst<Note>,
    /// Whether the last in a burst wanted a sound.
    sound: bool,
    waits: Option<Task<()>>,
    /// While hideCore is gone.
    missed: Option<Task<()>>,
}

impl Notifier {
    pub fn new(store: Entity<Store>, updates: Entity<Updates>, cx: &mut Context<Self>) -> Self {
        cx.observe(&store, |this, _, cx| this.look(cx)).detach();
        cx.observe(&updates, |this, _, cx| this.look_at_updates(cx))
            .detach();
        cx.subscribe(&store, |this, _, over: &WorkOver, cx| {
            this.work_is_over(over, cx);
        })
        .detach();
        Self {
            store,
            updates,
            watch: Watch::default(),
            burst: Burst::default(),
            sound: true,
            waits: None,
            missed: None,
        }
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let found = self
            .watch
            .look(store.snapshot(), store.start(), Instant::now());
        if store.snapshot().engine.is_some() {
            self.missed = None;
        }
        for (kind, note) in found.notes {
            self.tell(kind, note, cx);
        }
        if found.gone {
            self.missed = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(COMES_BACK).await;
                let _ = this.update(cx, |this, cx| this.is_missed(cx));
            }));
        }
    }

    fn is_missed(&mut self, cx: &mut Context<Self>) {
        let mut found = Found::default();
        found.push(
            Kind::Engine,
            "Docker stopped answering",
            "hideCore ended by itself. Open it to start it again.",
            About::Engine,
        );
        for (kind, note) in found.notes {
            self.tell(kind, note, cx);
        }
    }

    /// Once for each version, also over the runs of the app.
    fn look_at_updates(&mut self, cx: &mut Context<Self>) {
        let Some(version) = self.updates.read(cx).news() else {
            return;
        };
        let version = version.to_string();
        if Remembered::get(cx).told_version.as_ref() == Some(&version) {
            return;
        }
        let note = Note {
            title: "A new version is ready".into(),
            body: format!("hideCore {version}\nNothing is downloaded until you say so."),
            about: About::Update,
        };
        Remembered::change(cx, |remembered| remembered.told_version = Some(version));
        self.tell(Kind::Update, note, cx);
    }

    fn work_is_over(&mut self, over: &WorkOver, cx: &mut Context<Self>) {
        if over.took < LONG {
            return;
        }
        let took = format!("After {}", how_long(over.took));
        let (title, rest) = match &over.failed {
            None => ("A task is finished", took),
            Some(why) => ("A task failed", first_line(why)),
        };
        let note = Note {
            title: title.into(),
            body: format!("{}\n{rest}", over.doing),
            about: About::Work(over.kind),
        };
        self.tell(Kind::Task, note, cx);
    }

    /// Sends it, unless the user sees it anyway or does not want its kind.
    fn tell(&mut self, kind: Kind, note: Note, cx: &mut Context<Self>) {
        if sees(&note.about, cx) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let config = cx.background_executor().spawn(async {
                let config = Paths::current().and_then(|paths| config::read(&paths).ok());
                // A file with a mistake turns nothing off.
                config.map(|config| config.notifications)
            });
            let config = config.await.unwrap_or_default();
            if kind.is_wanted(&config) {
                let _ = this.update(cx, |this, cx| {
                    this.sound = config.sound;
                    let (now, wait) = this.burst.add(note);
                    if let Some(note) = now {
                        send(note, config.sound, cx);
                    }
                    this.wait(wait, cx);
                });
            }
        })
        .detach();
    }

    fn wait(&mut self, wait: Option<Duration>, cx: &mut Context<Self>) {
        let Some(wait) = wait else { return };
        self.waits = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| {
                let (held, wait) = this.burst.ended();
                if let Some(held) = held {
                    send(Note::of(held), this.sound, cx);
                }
                this.wait(wait, cx);
            });
        }));
    }
}

fn first_line(text: &SharedString) -> String {
    text.lines().next().unwrap_or_default().to_owned()
}

/// Whether the user looks at that very thing: the window is in front, and shows it. All but
/// a container has its line there whatever the page.
fn sees(about: &About, cx: &mut App) -> bool {
    let Some(section) = window::in_front(cx) else {
        return false;
    };
    match about {
        About::Container(_) | About::Containers => {
            matches!(section, Section::Containers | Section::Projects)
        }
        _ => shown::window(cx).is_some(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn up() -> Snapshot {
        Snapshot {
            engine: Some(EngineState::Running),
            loaded: true,
            ..Snapshot::default()
        }
    }

    fn fall(number: u64, name: &str, code: i64) -> Fall {
        Fall {
            number,
            id: format!("id of {name}"),
            name: name.to_owned(),
            code,
            out_of_memory: code == 137,
        }
    }

    fn titles(found: &Found) -> Vec<&str> {
        let notes = found.notes.iter();
        notes.map(|(_, note)| note.title.as_str()).collect()
    }

    #[test]
    fn a_container_that_keeps_falling_is_told_of_once() {
        let begin = Instant::now();
        let mut watch = Watch::default();
        let with = |falls: &[Fall]| Snapshot {
            falls: Arc::new(falls.to_vec()),
            ..up()
        };
        let mut look = |falls: &[Fall], after: u64| {
            let now = begin + Duration::from_secs(after);
            let found = watch.look(&with(falls), &Start::NotAsked, now);
            let bodies = found.notes.into_iter().map(|(_, note)| note.body);
            bodies.collect::<Vec<_>>()
        };
        let first = [fall(1, "web", 1), fall(2, "db", 137)];
        assert_eq!(
            look(&first, 0),
            ["web\nExit code 1", "db\nIt ran out of memory"]
        );
        // The same again is no news.
        assert!(look(&first, 1).is_empty());
        assert!(look(&[fall(3, "web", 1)], 200).is_empty());
        // Counted from the last time, not from the first.
        assert!(look(&[fall(4, "web", 1)], 400).is_empty());
        assert_eq!(look(&[fall(5, "web", 2)], 701), ["web\nExit code 2"]);
    }

    #[test]
    fn the_disk_is_told_of_again_only_after_there_was_room() {
        let now = Instant::now();
        let mut watch = Watch::default();
        let mut look = |room| {
            let snapshot = Snapshot { room, ..up() };
            let found = watch.look(&snapshot, &Start::NotAsked, now);
            found.notes.len()
        };
        use RoomLeft::{Enough, Little, None};
        let counts = [Enough, Little, Little, None, Little, None, Enough, Little].map(&mut look);
        assert_eq!(counts, [0, 1, 0, 1, 0, 1, 0, 1]);
    }

    #[test]
    fn an_engine_that_was_stopped_is_no_news() {
        let now = Instant::now();
        let mut watch = Watch::default();
        let mut look = |engine, fell, start: &Start| {
            let snapshot = Snapshot {
                engine,
                fell,
                ..up()
            };
            let found = watch.look(&snapshot, start, now);
            (titles(&found).join(", "), found.gone)
        };
        use EngineState::{Running, Stopped, Stopping};
        let quiet = (String::new(), false);
        for engine in [Some(Running), Some(Stopping), Some(Stopped), None] {
            assert_eq!(look(engine, None, &Start::NotAsked), quiet);
        }
        // The app restarts it.
        assert_eq!(look(Some(Running), None, &Start::NotAsked), quiet);
        assert_eq!(look(None, None, &Start::Going), quiet);

        assert_eq!(look(Some(Running), None, &Start::NotAsked), quiet);
        let ended = Some(Fell::Ended);
        let told = look(Some(Stopped), ended.clone(), &Start::NotAsked);
        assert_eq!(told, ("Docker stopped".to_owned(), false));
        assert_eq!(look(Some(Stopped), ended, &Start::NotAsked), quiet);
        // It is up again, and then hideCore itself is gone.
        assert_eq!(look(Some(Running), None, &Start::NotAsked), quiet);
        let gone = look(None, None, &Start::NotAsked);
        assert_eq!(gone, (String::new(), true));
    }

    #[test]
    fn what_programs_write_is_shown_as_text() {
        assert_eq!(clean(" a\u{1b}[1m\tb\nc\u{202e}d ", 100), "a[1m b\ncd");
        assert_eq!(clean("áéíóú", 3), "áéí…");
        assert_eq!(clean("áéí", 3), "áéí");
    }

    #[test]
    fn times_read_naturally() {
        let text = |seconds| how_long(Duration::from_secs(seconds));
        assert_eq!(text(42), "42 s");
        assert_eq!(text(120), "2 min");
        assert_eq!(text(185), "3 min 5 s");
        assert_eq!(text(3600), "1 h");
        assert_eq!(text(3725), "1 h 2 min");
    }

    #[test]
    fn a_click_leads_to_what_it_is_about_and_only_in_its_run() {
        let (clicked, _) = mpsc::unbounded();
        let mut sending = Sending {
            run: "run1".into(),
            count: 0,
            about: VecDeque::new(),
            clicked,
        };
        let web = sending.tag(About::Container("web".into()));
        let disk = sending.tag(About::Disk);
        assert_ne!(web, disk);
        assert_eq!(sending.about(&web), Some(About::Container("web".into())));
        assert_eq!(sending.about("run0/0"), None);
        for _ in 0..MOST_SENT {
            sending.tag(About::Nothing);
        }
        assert_eq!(sending.about(&disk), None);
    }

    #[test]
    fn many_at_once_lead_to_their_list() {
        let note = Note {
            title: "A container ended with an error".into(),
            body: "web\nExit code 1".into(),
            about: About::Container("web".into()),
        };
        let one = Note::of(Held::One(note.clone()));
        assert_eq!(one, note);
        let many = Note::of(Held::Many(7, note));
        assert_eq!(many.title, "7 more notifications");
        assert_eq!(
            many.body,
            "The last one: A container ended with an error\nweb"
        );
        assert_eq!(many.about, About::Containers);
    }
}
