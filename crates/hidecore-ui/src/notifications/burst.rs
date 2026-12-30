//! Many notifications in a short time become few.

use std::time::Duration;

/// How many show one by one in [`BURST`]; the rest wait and become one.
const FEW: usize = 3;
const BURST: Duration = Duration::from_secs(10);
/// The longest wait between two summaries, while it goes on and on.
const LONGEST: Duration = Duration::from_secs(60);

/// What waits, or what is to be shown of it.
#[derive(Debug, PartialEq, Eq)]
pub enum Held<T> {
    One(T),
    /// How many, and the last of them.
    Many(usize, T),
}

#[derive(Debug)]
pub struct Burst<T> {
    sent: usize,
    held: usize,
    last: Option<T>,
    /// How long the wait is now; zero outside a burst.
    wait: Duration,
}

impl<T> Default for Burst<T> {
    fn default() -> Self {
        Self {
            sent: 0,
            held: 0,
            last: None,
            wait: Duration::ZERO,
        }
    }
}

impl<T> Burst<T> {
    /// Takes one: gives it back if it is to be shown now, and how long to wait before
    /// [`Self::ended`] if a wait starts.
    pub fn add(&mut self, one: T) -> (Option<T>, Option<Duration>) {
        let starts = self.wait.is_zero().then(|| {
            self.wait = BURST;
            BURST
        });
        if self.sent < FEW {
            self.sent += 1;
            return (Some(one), starts);
        }
        self.held += 1;
        self.last = Some(one);
        (None, starts)
    }

    /// The wait is over: what to show of those held back, and the next wait if it goes on.
    pub fn ended(&mut self) -> (Option<Held<T>>, Option<Duration>) {
        let Some(last) = self.last.take() else {
            *self = Self::default();
            return (None, None);
        };
        self.wait = (self.wait * 2).min(LONGEST);
        let held = match std::mem::take(&mut self.held) {
            1 => Held::One(last),
            many => Held::Many(many, last),
        };
        (Some(held), Some(self.wait))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_burst_becomes_one() {
        let mut burst = Burst::default();
        assert_eq!(burst.add(1), (Some(1), Some(BURST)));
        assert_eq!(burst.add(2), (Some(2), None));
        assert_eq!(burst.add(3), (Some(3), None));
        for one in 4..=53 {
            assert_eq!(burst.add(one), (None, None));
        }
        assert_eq!(burst.ended(), (Some(Held::Many(50, 53)), Some(BURST * 2)));

        // It goes on: still one at a time, less and less often.
        assert_eq!(burst.add(54), (None, None));
        assert_eq!(burst.ended(), (Some(Held::One(54)), Some(BURST * 4)));
        burst.add(55);
        assert_eq!(burst.ended().1, Some(LONGEST));

        // Quiet again: the next one shows at once.
        assert_eq!(burst.ended(), (None, None));
        assert_eq!(burst.add(56), (Some(56), Some(BURST)));
    }
}
