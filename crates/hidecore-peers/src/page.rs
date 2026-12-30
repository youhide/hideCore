//! The pairing page, as far as the network is concerned: while it is open one stranger at a time may
//! ask, or be asked. The user opens it, and nothing else does (ADR 0045, 3). Both computers have one: whoever
//! stands in between can try its luck at either.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use tokio::sync::Notify;
use tokio::time::{Instant, sleep_until};

use crate::Error;

/// How long it is open at most.
pub const OPEN: Duration = Duration::from_secs(5 * 60);
/// So many that did not become a pair end it.
pub const FAILED: u8 = 3;

/// The wall clock is looked at so often, which goes on while the computer sleeps.
const LOOK: Duration = Duration::from_secs(5);

#[derive(Debug, Default, Clone)]
pub struct Page(Arc<Inner>);

#[derive(Debug, Default)]
struct Inner {
    state: Mutex<State>,
    /// It was opened anew, or closed.
    turned: Notify,
}

#[derive(Debug, Default)]
struct State {
    /// Which opening it is, so that what is left of an earlier one ends nothing.
    count: u64,
    until: Option<Until>,
    failed: u8,
    busy: bool,
}

/// By both clocks: one stands still while the computer sleeps, and the other can be set.
#[derive(Debug, Clone, Copy)]
struct Until(Instant, SystemTime);

impl State {
    fn until(&self) -> Option<Instant> {
        let open = |until: &Until| Instant::now() < until.0 && SystemTime::now() < until.1;
        self.until.filter(open).map(|until| until.0)
    }
}

impl Page {
    /// Opens it anew, for [`OPEN`]. One that is being asked is not heard any more.
    pub fn open(&self) {
        self.turn_over(Some(Until(Instant::now() + OPEN, SystemTime::now() + OPEN)));
    }

    pub fn close(&self) {
        self.turn_over(None);
    }

    fn turn_over(&self, until: Option<Until>) {
        let mut state = self.lock();
        *state = State {
            count: state.count + 1,
            until,
            ..State::default()
        };
        drop(state);
        self.0.turned.notify_waiters();
    }

    pub fn is_open(&self) -> bool {
        self.lock().until().is_some()
    }

    /// Whether somebody would get a turn now.
    pub fn is_free(&self) -> bool {
        let state = self.lock();
        state.until().is_some() && !state.busy
    }

    /// One turn, for the moment from which on one of the two can know the digits: from there it is
    /// a try. Before that a stranger that says nothing would keep all others out. While
    /// it is there no other gets one.
    pub fn turn(&self) -> Result<Turn, Error> {
        let mut state = self.lock();
        if state.until().is_none() || state.busy {
            return Err(Error::NotNow);
        }
        state.busy = true;
        Ok(Turn {
            page: self.clone(),
            count: state.count,
            paired: false,
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One try. Dropped, it has failed.
#[derive(Debug)]
pub struct Turn {
    page: Page,
    count: u64,
    paired: bool,
}

impl Turn {
    /// Whether the page is still the one that this began on.
    pub fn is_on(&self) -> bool {
        let state = self.page.lock();
        state.count == self.count && state.until().is_some()
    }

    /// Waits until it is not.
    pub async fn ended(&self) {
        loop {
            let turned = self.page.0.turned.notified();
            let mut turned = std::pin::pin!(turned);
            // Before the look, or what comes in between is missed.
            turned.as_mut().enable();
            let until = {
                let state = self.page.lock();
                state.until().filter(|_| state.count == self.count)
            };
            let Some(until) = until else { return };
            tokio::select! {
                () = turned => {}
                () = sleep_until(until.min(Instant::now() + LOOK)) => {}
            }
        }
    }

    /// They are a pair, and the page has done its work.
    pub fn paired(mut self) {
        self.paired = true;
        let ours = self.page.lock().count == self.count;
        if ours {
            self.page.close();
        }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let mut state = self.page.lock();
        if state.count != self.count || self.paired {
            return;
        }
        state.busy = false;
        state.failed += 1;
        if state.failed >= FAILED {
            state.until = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_refused(page: &Page) -> bool {
        matches!(page.turn(), Err(Error::NotNow))
    }

    #[test]
    fn it_is_closed_until_it_is_opened() {
        let page = Page::default();
        assert!(is_refused(&page));
        page.open();
        drop(page.turn().unwrap());
        page.close();
        assert!(is_refused(&page));
    }

    #[test]
    fn one_at_a_time() {
        let page = Page::default();
        page.open();
        let turn = page.turn().unwrap();
        assert!(!page.is_free() && is_refused(&page));
        drop(turn);
        page.turn().unwrap();
    }

    #[test]
    fn three_that_fail_close_it() {
        let page = Page::default();
        page.open();
        for _ in 0..FAILED {
            drop(page.turn().unwrap());
        }
        assert!(is_refused(&page));
        page.open();
        assert!(page.turn().is_ok());
    }

    #[test]
    fn a_pair_closes_it() {
        let page = Page::default();
        page.open();
        page.turn().unwrap().paired();
        assert!(!page.is_open());
    }

    #[test]
    fn what_is_left_of_an_earlier_page_does_nothing_to_this_one() {
        let page = Page::default();
        page.open();
        let (old, older) = (page.turn().unwrap(), page.clone());
        page.open();
        assert!(!old.is_on());
        let new = page.turn().unwrap();
        old.paired();
        assert!(new.is_on());
        assert!(is_refused(&older));
    }

    #[tokio::test(start_paused = true)]
    async fn it_closes_by_itself() {
        let page = Page::default();
        page.open();
        let turn = page.turn().unwrap();
        turn.ended().await;
        assert!(!turn.is_on());
        drop(turn);
        assert!(is_refused(&page));
    }

    #[tokio::test(start_paused = true)]
    async fn it_closes_while_the_computer_sleeps() {
        let page = Page::default();
        page.open();
        let turn = page.turn().unwrap();
        // The other clock has not moved.
        page.lock().until.as_mut().unwrap().1 = SystemTime::now();
        assert!(!page.is_open());
        let before = Instant::now();
        turn.ended().await;
        assert!(before.elapsed() <= LOOK);
    }
}
