//! What takes a while with the files of a machine that is there (ADR 0037): a snapshot, the
//! way back to one, and a second machine.
//!
//! Where the disk can have the same blocks in two files, a machine that runs only stands still
//! for as long as its files are cloned. Elsewhere it has to be off, for as long as they are
//! copied. Whatever goes wrong, it runs again if it did before.

use std::sync::TryLockError;

use hidecore_core::cgroups::Frozen;
use hidecore_core::machine::{
    MOVING, MachineJob, Measured, Move, STARTING, Snapshot, WRITING, check_snapshot_name,
};
use hidecore_guest::copy::{Devices, How, measure};
use hidecore_guest::snapshots::{self, Asker, Beside, ROOT, Taken};

use super::*;

/// A copy to make of files that something may be at work with.
struct Copy<'a> {
    kept: &'a Arc<Kept>,
    /// Of which snapshot, with which nothing is at work, or of the machine as it is.
    snapshot: Option<&'a str>,
    /// Whose each file is to be, by whose it is.
    whose: &'a dyn Fn(u32) -> u32,
    /// Whether the machine may be shut down for it.
    stop: bool,
}

/// What a machine was given as it was shut down: to start it again.
type Again = Option<Given>;

impl Machines {
    pub fn work(self: &Arc<Self>, job: &MachineJob, asker: &mut Asker) -> io::Result<()> {
        match job {
            MachineJob::Snapshot {
                name,
                snapshot,
                stop,
            } => self.snapshot(name, snapshot, *stop, asker),
            MachineJob::Back {
                name,
                snapshot,
                keep,
            } => self.back(name, snapshot, keep.as_deref(), asker),
            MachineJob::Copy {
                name,
                from,
                to,
                stop,
            } => self.copy(name, from.as_deref(), to, *stop, asker),
        }
    }

    /// Adds up what a copy of a machine's files takes.
    pub fn measure(&self, name: &str) -> io::Result<Measured> {
        self.get(name)?;
        let stop = || self.closing();
        let place = disk::place(name);
        let moves = if disk::is_to_move(name) {
            Some(Move {
                size: measure(&place, &stop)?.bytes,
                room: disk::room()?,
            })
        } else {
            None
        };
        Ok(Measured {
            size: measure(&place.join(ROOT), &stop)?.bytes,
            room: snapshots::room(&disk::beside(name))?,
            moves,
        })
    }

    /// Deletes a snapshot. It is gone at once; its space comes back in the background.
    pub fn forget(&self, name: &str, snapshot: &str) -> io::Result<()> {
        let kept = self.get(name)?;
        let _work = kept.begin()?;
        kept.find(snapshot)?;
        let place = snapshots::folder(&disk::place(name), snapshot);
        let place = snapshots::set_aside(&disk::beside(name), &place)?;
        kept.look_up_snapshots();
        self.tell();
        std::thread::spawn(move || remove(&place));
        Ok(())
    }

    fn snapshot(
        self: &Arc<Self>,
        name: &str,
        snapshot: &str,
        stop: bool,
        asker: &mut Asker,
    ) -> io::Result<()> {
        let kept = self.get(name)?;
        let _work = kept.begin()?;
        kept.may_be_new(snapshot)?;
        let copy = Copy {
            kept: &kept,
            snapshot: None,
            whose: &|id| id,
            stop,
        };
        let gone = asker.gone.clone();
        self.copied(copy, asker, |beside, size| {
            let owner = kept.later.lock().expect("never poisoned").owner;
            let taken = Taken::new(snapshot, size, owner);
            beside.become_snapshot(&disk::place(name), &taken, &|| self.gives_up(&gone))?;
            kept.look_up_snapshots();
            self.tell();
            Ok(())
        })
    }

    fn copy(
        self: &Arc<Self>,
        name: &str,
        from: Option<&str>,
        to: &str,
        stop: bool,
        asker: &mut Asker,
    ) -> io::Result<()> {
        check_name(to).map_err(io::Error::other)?;
        let kept = self.get(name)?;
        let _work = kept.begin()?;
        if let Some(snapshot) = from {
            kept.find(snapshot)?;
        }
        let number = self.reserve(to)?;
        let (theirs, ids) = (
            Ids::of(kept.settings.number, false, boxed()),
            Ids::of(number, false, boxed()),
        );
        let copy = Copy {
            kept: &kept,
            snapshot: from,
            whose: &|id| ids.from_another(&theirs, id),
            stop,
        };
        let mut file = None;
        let gone = asker.gone.clone();
        let made = self.copied(copy, asker, |beside, _| {
            file = Some(self.second(&kept, &beside, to, &ids, number)?);
            beside.become_machine(&disk::for_new().join(to), &|| self.gives_up(&gone))
        });
        let mut making = self.making.lock().expect("never poisoned");
        making.retain(|(name, _)| name != to);
        drop(making);
        // It may be there although the first one did not start again.
        if let Some(file) = file.filter(|_| disk::place(to).exists()) {
            keep(&mut self.kept.lock().expect("never poisoned"), file);
            self.tell();
        }
        made
    }

    /// Makes a machine of its own of a copy: what is to be the only one of its kind on a
    /// network or in a log is another one there.
    fn second(
        &self,
        first: &Kept,
        beside: &Beside,
        name: &str,
        ids: &Ids,
        number: u32,
    ) -> io::Result<File> {
        let root = beside.root();
        let settings = Settings {
            name: name.to_owned(),
            id: system::new_id()?,
            number,
            ..first.settings.clone()
        };
        let had_keys = system::another(&root, ids, &first.settings.name, name, &settings.id)?;
        if had_keys {
            let script = "ssh-keygen -A".to_owned();
            // Quick, and nothing to give up half way.
            let never = Arc::default();
            self.run_script(name, number, &root, script, &mut |_| (), &never)
                .map_err(doing("making its SSH keys"))?;
        }
        let choices = first.later.lock().expect("never poisoned").choices.clone();
        let later = Later {
            choices: Choices {
                keep_running: None,
                ..choices
            },
            rest: Rest::Off,
            owner: Owner::Machine,
        };
        let file = File { settings, later };
        file.write(beside.path())?;
        Ok(file)
    }

    fn back(
        self: &Arc<Self>,
        name: &str,
        snapshot: &str,
        keep: Option<&str>,
        asker: &mut Asker,
    ) -> io::Result<()> {
        let kept = self.get(name)?;
        let _work = kept.begin()?;
        let taken = kept.find(snapshot)?;
        let gone = asker.gone.clone();
        let stop = || self.gives_up(&gone);
        let machine = disk::place(name);
        let now = match keep {
            Some(keep) => {
                kept.may_be_new(keep)?;
                Some((keep, measure(&machine.join(ROOT), &stop)?.bytes))
            }
            None => None,
        };
        // Nothing is at work with a snapshot: the machine runs until the copy is there.
        let from = snapshots::folder(&machine, snapshot).join(ROOT);
        // It stays on the disk that it is on.
        let (beside, _) = self.beside(&from, &disk::beside(name), &|id| id, asker)?;
        asker.step(WRITING);
        // While it still runs: there is less to wait for once it is off.
        beside.settle()?;

        let mut run = kept.run.lock().expect("never poisoned");
        let again = self.halt(&kept, &mut run, asker)?;
        let exchange = || {
            // The last moment at which it can be given up.
            if stop() {
                return Err(snapshots::given_up());
            }
            let owner = kept.later.lock().expect("never poisoned").owner;
            let now = now.map(|(name, size)| Taken::new(name, size, owner));
            // Whoever they belong to, the next start sees to it.
            kept.change(|later| later.owner = Owner::Either)?;
            beside.become_files_of(&machine, now.as_ref())?;
            kept.change(|later| later.owner = taken.owner)
        };
        let gone_back = exchange();
        // The user may have another name there.
        kept.look_up_ssh();
        kept.look_up_snapshots();
        self.go_on(&kept, &mut run, again, asker, gone_back)
    }

    /// Whether what takes a while is to end: nobody waits for it any more, or the engine ends.
    fn gives_up(&self, gone: &AtomicBool) -> bool {
        gone.load(Ordering::SeqCst) || self.closing()
    }

    /// Copies files into a folder beside the machines, and has `then` do something with it and
    /// what it takes.
    fn copied(
        self: &Arc<Self>,
        copy: Copy,
        asker: &mut Asker,
        then: impl FnOnce(Beside, u64) -> io::Result<()>,
    ) -> io::Result<()> {
        let Copy {
            kept,
            snapshot,
            whose,
            stop,
        } = copy;
        disk::ready()?;
        let to = disk::for_new();
        let then = |beside, size, asker: &mut Asker| {
            asker.step(WRITING);
            then(beside, size)
        };
        let name = &kept.settings.name;
        if let Some(snapshot) = snapshot {
            let from = snapshots::folder(&disk::place(name), snapshot).join(ROOT);
            let (beside, size) = self.beside(&from, &to, whose, asker)?;
            return then(beside, size, asker);
        }
        let from = || disk::place(name).join(ROOT);
        let mut run = kept.run.lock().expect("never poisoned");
        let moves = disk::is_to_move(name);
        if run.is_none() {
            if moves {
                self.bring_over(kept, asker)?;
            }
            let (beside, size) = self.beside(&from(), &to, whose, asker)?;
            return then(beside, size, asker);
        }
        if self.clones(name) {
            // What it wrote, while it goes on: there is less to write while it stands still.
            rustix::fs::syncfs(fs::File::open(from())?)?;
            let still = Frozen::new(&Path::new(CGROUPS).join(name))?;
            let copied = self.beside(&from(), &to, whose, asker);
            drop(still);
            drop(run);
            let (beside, size) = copied?;
            return then(beside, size, asker);
        }
        if !stop {
            return Err(io::Error::other(format!(
                "{name} runs, and its files can only be copied whole while it is off"
            )));
        }
        // Before anything is stopped.
        let all = if moves { disk::place(name) } else { from() };
        self.has_room(&all, &to, asker)?;
        let again = self.halt(kept, &mut run, asker)?;
        let copied = if moves {
            self.bring_over(kept, asker)
        } else {
            Ok(())
        };
        let copied = copied.and_then(|()| self.beside(&from(), &to, whose, asker));
        // The rest does not touch the machine.
        let started = self.go_on(kept, &mut run, again, asker, Ok(()));
        drop(run);
        let (beside, size) = copied?;
        then(beside, size, asker)?;
        started
    }

    /// Moves a machine, which does not run, to the disk that new ones are on.
    fn bring_over(&self, kept: &Kept, asker: &mut Asker) -> io::Result<()> {
        let (from, to) = (disk::place(&kept.settings.name), disk::for_new());
        let size = self.has_room(&from, &to, asker)?;
        asker.step(MOVING);
        let gone = asker.gone;
        let stop = || self.gives_up(gone);
        let left = snapshots::bring_over(&from, &to, size, asker, &stop)?;
        std::thread::spawn(move || remove(&left));
        // Something may have been chosen for it meanwhile.
        kept.write()?;
        self.tell();
        Ok(())
    }

    /// Copies files into a new folder beside the machines in `to`. Returns it with what they take.
    fn beside(
        &self,
        from: &Path,
        to: &Path,
        whose: &dyn Fn(u32) -> u32,
        asker: &mut Asker,
    ) -> io::Result<(Beside, u64)> {
        let own = disk::for_new();
        let all = if from.starts_with(&own) && *self.clones.get_or_init(|| snapshots::clones(&own))
        {
            None
        } else {
            Some(self.has_room(from, to, asker)?)
        };
        asker.step("Copying its files");
        let gone = asker.gone;
        let stop = || self.gives_up(gone);
        let beside = Beside::new(to)?;
        let how = How {
            whose,
            stop: &stop,
            count: &|_| (),
            devices: Devices::LeftOut,
        };
        let size = asker.copy(from, &beside.root(), all, &how)?;
        Ok((beside, size))
    }

    /// Fails if a whole copy of `from` leaves too little of the disk free that `to` is on. Returns what it
    /// takes.
    fn has_room(&self, from: &Path, to: &Path, asker: &Asker) -> io::Result<u64> {
        let gone = asker.gone.clone();
        let stop = || self.gives_up(&gone);
        let size = measure(from, &stop)?.bytes;
        asker.has_room(size, to)?;
        Ok(size)
    }

    /// Shuts a machine down for a while. Where that fails it is started again.
    fn halt(
        self: &Arc<Self>,
        kept: &Arc<Kept>,
        run: &mut MutexGuard<Option<Running>>,
        asker: &mut Asker,
    ) -> io::Result<Again> {
        let Some(given) = run.as_ref().map(|running| running.given.clone()) else {
            return Ok(None);
        };
        asker.step(format!("Shutting {} down", kept.settings.name));
        // It is not off for good: should the VM end meanwhile, it starts with the next one.
        match self.stop_locked(kept, run, DOWN) {
            Ok(()) => Ok(Some(given)),
            Err(error) => {
                let failed = self.go_on(kept, run, Some(given), asker, Err(error));
                failed.map(|()| None)
            }
        }
    }

    /// Starts a machine that was shut down for a while, however that went.
    fn go_on(
        self: &Arc<Self>,
        kept: &Arc<Kept>,
        run: &mut MutexGuard<Option<Running>>,
        again: Again,
        asker: &mut Asker,
        went: io::Result<()>,
    ) -> io::Result<()> {
        let name = &kept.settings.name;
        let started = match again.filter(|_| !self.closing()) {
            Some(given) => {
                asker.step(format!("{STARTING}{name}"));
                self.start_locked(kept, given).map(|running| {
                    **run = Some(running);
                    kept.up.store(true, Ordering::SeqCst);
                })
            }
            None => Ok(()),
        };
        if started.is_err() {
            kept.now(Rest::Off);
        }
        self.tell();
        match (went, started) {
            (went, Ok(())) => went,
            (Ok(()), Err(error)) => Err(doing("it was done, but")(error)),
            (Err(went), Err(error)) => Err(io::Error::other(format!("{went}; and then: {error}"))),
        }
    }

    /// Whether the agent is about to end.
    fn closing(&self) -> bool {
        self.closing.load(Ordering::SeqCst)
    }
}

impl Kept {
    /// Has the machine's files and snapshots to itself for as long as what it returns is there.
    pub(super) fn begin(&self) -> io::Result<MutexGuard<'_, ()>> {
        self.work.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => io::Error::new(
                io::ErrorKind::ResourceBusy,
                format!(
                    "something else is being done with {}: try again when that is over",
                    self.settings.name
                ),
            ),
            TryLockError::Poisoned(_) => unreachable!("never poisoned"),
        })
    }

    pub(super) fn look_up_snapshots(&self) {
        let taken = snapshots::list(&disk::place(&self.settings.name));
        *self.snapshots.lock().expect("never poisoned") = taken;
    }

    pub(super) fn snapshots(&self) -> Vec<Snapshot> {
        let taken = self.snapshots.lock().expect("never poisoned");
        taken.iter().map(|taken| taken.snapshot.clone()).collect()
    }

    fn find(&self, snapshot: &str) -> io::Result<Taken> {
        let taken = self.snapshots.lock().expect("never poisoned");
        let found = taken.iter().find(|taken| taken.snapshot.name == snapshot);
        found.cloned().ok_or_else(|| {
            let name = &self.settings.name;
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("{name} has no snapshot called {snapshot}"),
            )
        })
    }

    fn may_be_new(&self, snapshot: &str) -> io::Result<()> {
        check_snapshot_name(snapshot).map_err(io::Error::other)?;
        if snapshots::folder(&disk::place(&self.settings.name), snapshot).exists() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "{} has a snapshot called {snapshot} already",
                    self.settings.name
                ),
            ));
        }
        Ok(())
    }
}
