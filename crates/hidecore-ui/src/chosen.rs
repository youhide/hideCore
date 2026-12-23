//! Which rows of a list are chosen: one, or several with Shift and with Command or
//! Control, as the system's own lists have it.

/// Rows by their ID. The list says which there are, and in which order they show.
#[derive(Debug, Default)]
pub struct Chosen {
    /// In the order of choosing.
    ids: Vec<String>,
    /// Where a row chosen with Shift reaches from.
    from: Option<String>,
    /// Where the arrows go on.
    at: Option<String>,
}

impl Chosen {
    pub fn ids(&self) -> &[String] {
        &self.ids
    }

    /// The one that is chosen, if no other is.
    pub fn one(&self) -> Option<&String> {
        match &self.ids[..] {
            [one] => Some(one),
            _ => None,
        }
    }

    pub fn is_several(&self) -> bool {
        self.ids.len() > 1
    }

    pub fn has(&self, id: &str) -> bool {
        self.ids.iter().any(|one| one == id)
    }

    /// The row the keyboard is at.
    pub fn at(&self) -> Option<&str> {
        self.at.as_deref()
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn only(&mut self, id: &str) {
        self.ids = vec![id.to_owned()];
        (self.from, self.at) = (Some(id.to_owned()), Some(id.to_owned()));
    }

    /// Adds a row, or takes it out.
    pub fn toggle(&mut self, id: &str) {
        let before = self.ids.len();
        self.ids.retain(|one| one != id);
        if self.ids.len() == before {
            self.ids.push(id.to_owned());
        }
        (self.from, self.at) = (Some(id.to_owned()), Some(id.to_owned()));
    }

    /// Chooses all from the last one chosen without Shift through `id`.
    pub fn through(&mut self, id: &str, rows: &[&str]) {
        let place = |id: &str| rows.iter().position(|row| *row == id);
        let from = self.from.as_deref().and_then(place);
        let (Some(from), Some(to)) = (from, place(id)) else {
            return self.only(id);
        };
        let rows = &rows[from.min(to)..=from.max(to)];
        self.ids = rows.iter().map(|row| (*row).to_owned()).collect();
        self.at = Some(id.to_owned());
    }

    pub fn all(&mut self, rows: &[&str]) {
        self.ids = rows.iter().map(|row| (*row).to_owned()).collect();
        let is_there = |id: &&String| rows.contains(&id.as_str());
        if self.at.as_ref().filter(is_there).is_none() {
            self.at = self.ids.last().cloned();
        }
        self.from = self.ids.first().cloned();
    }

    /// Lets go of those that are no longer there.
    pub fn keep(&mut self, is_there: impl Fn(&str) -> bool) {
        self.ids.retain(|id| is_there(id));
        self.from.take_if(|id| !is_there(id));
        self.at.take_if(|id| !is_there(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROWS: [&str; 5] = ["a", "b", "c", "d", "e"];

    #[test]
    fn shift_reaches_from_the_last_one_chosen_without_it() {
        let mut chosen = Chosen::default();
        chosen.through("b", &ROWS);
        assert_eq!(chosen.ids(), ["b"]);
        chosen.through("d", &ROWS);
        assert_eq!(
            (chosen.ids(), chosen.at()),
            (&["b", "c", "d"].map(String::from)[..], Some("d"))
        );
        // Back over where it began.
        chosen.through("a", &ROWS);
        assert_eq!(chosen.ids(), ["a", "b"]);
        assert!(chosen.is_several() && chosen.one().is_none());

        // What it began at is gone.
        chosen.keep(|id| id != "b");
        assert_eq!(chosen.one().map(String::as_str), Some("a"));
        chosen.through("d", &["a", "c", "d"]);
        assert_eq!(chosen.ids(), ["d"]);
    }

    #[test]
    fn a_row_is_added_and_taken_out() {
        let mut chosen = Chosen::default();
        chosen.only("a");
        chosen.toggle("d");
        assert!(chosen.has("a") && chosen.has("d") && !chosen.has("b"));
        chosen.toggle("a");
        assert_eq!(chosen.one().map(String::as_str), Some("d"));
        chosen.toggle("d");
        assert!(chosen.ids().is_empty());

        chosen.all(&ROWS);
        assert_eq!((chosen.ids().len(), chosen.at()), (5, Some("d")));
        chosen.clear();
        assert_eq!((chosen.ids().len(), chosen.at()), (0, None));
    }
}
