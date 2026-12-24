//! One line of text as it is edited: the caret, what is selected, what an input method
//! composes, and undoing. Places are in bytes. It knows nothing about the screen.
//!
//! A secret one is in memory once, and is wiped when it goes. It shows as dots, says nothing
//! of its words, and cannot be undone.

use std::borrow::Cow;
use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;
use zeroize::Zeroize;

/// What a character of a secret shows as.
const DOT: &str = "•";

/// How many steps can be undone.
const STEPS: usize = 200;

/// Where the caret goes, or up to where text goes away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum To {
    Left,
    Right,
    WordLeft,
    WordRight,
    Start,
    End,
}

/// What a press of the pointer selects, and the drag after it adds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum By {
    Character,
    Word,
    All,
}

#[derive(Clone, Default)]
struct State {
    text: String,
    /// Where the selection began. The caret is its other end.
    anchor: usize,
    caret: usize,
}

/// Changes of one kind in a row are undone together.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Run {
    Typing,
    Deleting(To),
}

pub struct Line {
    now: State,
    /// What an input method has not finished yet. It is in the text already.
    marked: Option<Range<usize>>,
    undo: Vec<State>,
    redo: Vec<State>,
    run: Option<Run>,
    /// What the pointer pressed on, which a drag keeps selected.
    pressed: (Range<usize>, By),
    is_secret: bool,
    /// How often the text changed.
    changes: u64,
}

impl Drop for Line {
    fn drop(&mut self) {
        if self.is_secret {
            self.now.text.zeroize();
        }
    }
}

impl Line {
    /// The caret is at the end.
    pub fn new(text: &str) -> Self {
        Self {
            now: State {
                text: text.to_owned(),
                anchor: text.len(),
                caret: text.len(),
            },
            marked: None,
            undo: Vec::new(),
            redo: Vec::new(),
            run: None,
            pressed: (0..0, By::Character),
            is_secret: false,
            changes: 0,
        }
    }

    /// An empty one for a secret of so many bytes at most. It never grows, which would leave
    /// a copy behind.
    pub fn secret(longest: usize) -> Self {
        let mut line = Self::new("");
        line.now.text = String::with_capacity(longest);
        line.is_secret = true;
        line
    }

    pub fn is_secret(&self) -> bool {
        self.is_secret
    }

    pub fn changes(&self) -> u64 {
        self.changes
    }

    /// What is seen of the text.
    pub fn shown(&self) -> Cow<'_, str> {
        match self.is_secret {
            true => DOT.repeat(self.now.text.graphemes(true).count()).into(),
            false => self.text().into(),
        }
    }

    /// Where a place of the text is in what is shown.
    pub fn to_shown(&self, at: usize) -> usize {
        match self.is_secret {
            true => self.now.text[..at].graphemes(true).count() * DOT.len(),
            false => at,
        }
    }

    pub fn behind_shown(&self, at: usize) -> usize {
        if !self.is_secret {
            return at.min(self.now.text.len());
        }
        let mut places = self.now.text.grapheme_indices(true).map(|(at, _)| at);
        places.nth(at / DOT.len()).unwrap_or(self.now.text.len())
    }

    /// Whether a secret has room for `text` in the place of `range`.
    fn has_room(&self, range: &Range<usize>, text: &str) -> bool {
        let length = self.now.text.len() - range.len() + text.len();
        !self.is_secret || length <= self.now.text.capacity()
    }

    pub fn text(&self) -> &str {
        &self.now.text
    }

    pub fn caret(&self) -> usize {
        self.now.caret
    }

    pub fn selection(&self) -> Range<usize> {
        self.now.anchor.min(self.now.caret)..self.now.anchor.max(self.now.caret)
    }

    /// Whether the caret is before what is selected.
    pub fn is_reversed(&self) -> bool {
        self.now.caret < self.now.anchor
    }

    pub fn selected(&self) -> &str {
        &self.now.text[self.selection()]
    }

    pub fn is_all_selected(&self) -> bool {
        !self.now.text.is_empty() && self.selection() == (0..self.now.text.len())
    }

    pub fn marked(&self) -> Option<Range<usize>> {
        self.marked.clone()
    }

    /// Takes what is being composed as it is.
    pub fn unmark(&mut self) {
        self.marked = None;
    }

    pub fn select(&mut self, range: Range<usize>) {
        self.unmark();
        self.run = None;
        (self.now.anchor, self.now.caret) = (range.start, range.end);
    }

    pub fn select_all(&mut self) {
        self.select(0..self.now.text.len());
    }

    /// Moves the caret, and selects on the way if `selecting`.
    pub fn go(&mut self, to: To, selecting: bool) {
        self.unmark();
        self.run = None;
        let selection = self.selection();
        self.now.caret = match to {
            // Out of a selection, to its end on that side.
            To::Left if !selecting && !selection.is_empty() => selection.start,
            To::Right if !selecting && !selection.is_empty() => selection.end,
            to => self.place(to),
        };
        if !selecting {
            self.now.anchor = self.now.caret;
        }
    }

    fn place(&self, to: To) -> usize {
        let (text, caret) = (&self.now.text, self.now.caret);
        let words = || {
            text.split_word_bound_indices()
                .filter(|(_, word)| word.contains(char::is_alphanumeric))
        };
        match to {
            To::Left => text[..caret]
                .grapheme_indices(true)
                .next_back()
                .map_or(0, |(at, _)| at),
            To::Right => text[caret..]
                .graphemes(true)
                .next()
                .map_or(caret, |next| caret + next.len()),
            To::WordLeft if self.is_secret => 0,
            To::WordRight if self.is_secret => text.len(),
            To::WordLeft => words()
                .map(|(at, _)| at)
                .take_while(|&at| at < caret)
                .last()
                .unwrap_or(0),
            To::WordRight => words()
                .map(|(at, word)| at + word.len())
                .find(|&end| end > caret)
                .unwrap_or(text.len()),
            To::Start => 0,
            To::End => text.len(),
        }
    }

    /// The pointer is pressed there.
    pub fn press(&mut self, at: usize, by: By) {
        let part = self.part(at, by);
        self.select(part.clone());
        self.pressed = (part, by);
    }

    pub fn pressed_by(&self) -> By {
        self.pressed.1
    }

    /// The same with Shift: from where the selection began.
    pub fn press_on(&mut self, at: usize) {
        let anchor = self.now.anchor;
        self.pressed = (anchor..anchor, By::Character);
        self.drag(at);
    }

    /// The pointer goes there, still pressed.
    pub fn drag(&mut self, at: usize) {
        let (pressed, by) = self.pressed.clone();
        let part = self.part(at, by);
        self.select(if part.start < pressed.start {
            pressed.end..part.start
        } else {
            pressed.start..part.end.max(pressed.end)
        });
    }

    fn part(&self, at: usize, by: By) -> Range<usize> {
        let text = &self.now.text;
        match by {
            By::Character => {
                // Never within a character that is made of several.
                let at = text
                    .grapheme_indices(true)
                    .map(|(at, _)| at)
                    .take_while(|&start| start <= at)
                    .last()
                    .filter(|_| at < text.len())
                    .unwrap_or(text.len());
                at..at
            }
            By::Word if self.is_secret => 0..text.len(),
            By::Word => text
                .split_word_bound_indices()
                .take_while(|&(start, _)| start <= at)
                .last()
                .map_or(0..0, |(start, word)| start..start + word.len()),
            By::All => 0..text.len(),
        }
    }

    /// Puts `text` in the place of `range`, or else of what is being composed, or of
    /// what is selected.
    pub fn insert(&mut self, range: Option<Range<usize>>, text: &str) {
        let range = self.place_of(range);
        if range.is_empty() && text.is_empty() || !self.has_room(&range, text) {
            self.unmark();
            return;
        }
        if self.marked.is_none() {
            self.remember(Some(Run::Typing), &range, text);
        }
        self.replace(range, text);
        self.unmark();
    }

    /// The same for what an input method composes, which its next text replaces.
    /// `selection` is within `text`.
    pub fn compose(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
    ) {
        let range = self.place_of(range);
        if range.is_empty() && text.is_empty() || !self.has_room(&range, text) {
            self.unmark();
            return;
        }
        if self.marked.is_none() {
            self.remember(Some(Run::Typing), &range, text);
        }
        let start = range.start;
        self.replace(range, text);
        self.marked = (!text.is_empty()).then(|| start..start + text.len());
        if let Some(selection) = selection {
            self.now.anchor = start + selection.start;
            self.now.caret = start + selection.end;
        }
    }

    fn place_of(&self, range: Option<Range<usize>>) -> Range<usize> {
        range
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection())
    }

    /// Pasting, which is undone alone.
    pub fn paste(&mut self, text: &str) {
        self.unmark();
        let range = self.selection();
        if !(range.is_empty() && text.is_empty()) && self.has_room(&range, text) {
            self.remember(None, &range, text);
            self.replace(range, text);
        }
    }

    /// Deletes what is selected, or else from the caret on.
    pub fn delete(&mut self, to: To) {
        self.unmark();
        let selection = self.selection();
        let (run, range) = if selection.is_empty() {
            let (caret, end) = (self.now.caret, self.place(to));
            (Some(Run::Deleting(to)), caret.min(end)..caret.max(end))
        } else {
            (None, selection)
        };
        if !range.is_empty() {
            self.remember(run, &range, "");
            self.replace(range, "");
        }
    }

    fn replace(&mut self, range: Range<usize>, text: &str) {
        self.changes += 1;
        self.now.caret = range.start + text.len();
        self.now.anchor = self.now.caret;
        self.now.text.replace_range(range, text);
        // Text that is pressed on and changed is not that text anymore.
        self.pressed = (self.now.caret..self.now.caret, By::Character);
    }

    /// Notes how it is before a change, unless that goes on with the last one.
    fn remember(&mut self, run: Option<Run>, range: &Range<usize>, text: &str) {
        if self.is_secret {
            return;
        }
        let before = &self.now.text[..range.start];
        let new_word =
            before.ends_with(char::is_whitespace) && !text.starts_with(char::is_whitespace);
        let goes_on = run.is_some()
            && run == self.run
            && !(run == Some(Run::Typing) && (new_word || !range.is_empty()));
        self.run = run;
        self.redo.clear();
        if goes_on {
            return;
        }
        if self.undo.len() == STEPS {
            self.undo.remove(0);
        }
        self.undo.push(self.now.clone());
    }

    pub fn undo(&mut self) {
        self.unmark();
        self.run = None;
        // A composition that was given up may have left a step without a difference.
        while let Some(state) = self.undo.pop() {
            if state.text != self.now.text {
                self.redo.push(std::mem::replace(&mut self.now, state));
                return;
            }
        }
    }

    pub fn redo(&mut self) {
        self.unmark();
        self.run = None;
        if let Some(state) = self.redo.pop() {
            self.undo.push(std::mem::replace(&mut self.now, state));
        }
    }

    /// A place as the systems count, in units of UTF-16.
    pub fn to_utf16(&self, at: usize) -> usize {
        self.now.text[..at].encode_utf16().count()
    }

    pub fn range_to_utf16(&self, range: Range<usize>) -> Range<usize> {
        self.to_utf16(range.start)..self.to_utf16(range.end)
    }

    pub fn range_from_utf16(&self, range: Range<usize>) -> Range<usize> {
        range_from_utf16(&self.now.text, range)
    }
}

/// Never within a character, nor after the end.
pub fn range_from_utf16(text: &str, range: Range<usize>) -> Range<usize> {
    let place = |units: usize| {
        let mut before = 0;
        text.char_indices()
            .find(|(_, c)| {
                before += c.len_utf16();
                before > units
            })
            .map_or(text.len(), |(at, _)| at)
    };
    let start = place(range.start);
    start..place(range.end).max(start)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text with `|` at the caret, and `[` where the selection began.
    fn shown(line: &Line) -> String {
        let mut text = line.text().to_owned();
        let (anchor, caret) = (line.now.anchor, line.now.caret);
        if anchor == caret {
            text.insert(caret, '|');
        } else if anchor < caret {
            text.insert(caret, '|');
            text.insert(anchor, '[');
        } else {
            text.insert(anchor, '[');
            text.insert(caret, '|');
        }
        text
    }

    fn line(shown: &str) -> Line {
        let caret = shown.find('|').expect("a caret");
        let mut line = Line::new(&shown.replace('|', ""));
        line.select(caret..caret);
        line
    }

    #[track_caller]
    fn after(from: &str, act: impl FnOnce(&mut Line), to: &str) {
        let mut line = line(from);
        act(&mut line);
        assert_eq!(shown(&line), to);
    }

    #[test]
    fn the_caret_moves_by_whole_characters() {
        after("ação|", |line| line.go(To::Left, false), "açã|o");
        // An accent of its own, a family, a flag.
        for whole in ["a\u{303}", "👨‍👩‍👧", "🇧🇷", "👍🏽"] {
            let text = format!("x{whole}y");
            let mut line = Line::new(&text);
            line.go(To::Left, false);
            line.go(To::Left, false);
            assert_eq!(line.caret(), 1, "{whole}");
            line.go(To::Right, false);
            assert_eq!(line.caret(), 1 + whole.len(), "{whole}");
            line.delete(To::Left);
            assert_eq!(line.text(), "xy");
        }
        after("|ab", |line| line.go(To::Left, false), "|ab");
        after("ab|", |line| line.go(To::Right, false), "ab|");
        after("|", |line| line.go(To::WordRight, false), "|");
    }

    #[test]
    fn a_secret_is_dots_and_in_memory_once() {
        let mut line = Line::secret(12);
        let place = line.text().as_ptr();
        line.insert(None, "açã o");
        assert_eq!(line.shown(), "•••••");
        assert_eq!(line.text(), "açã o");
        // Places are those of the characters.
        assert_eq!(line.to_shown("aç".len()), "••".len());
        assert_eq!(line.behind_shown("••".len()), "aç".len());
        assert_eq!(line.behind_shown(100), line.text().len());
        // Neither a key nor a press tells where a word ends.
        line.go(To::WordLeft, false);
        assert_eq!(line.caret(), 0);
        line.press(1, By::Word);
        assert!(line.is_all_selected());
        line.go(To::End, false);
        // What does not fit is not taken, not even a part of it.
        line.paste("much too long");
        line.compose(None, "much too long", None);
        assert_eq!(line.text(), "açã o");
        line.insert(None, "12345");
        assert_eq!(line.text().len(), 12);
        line.delete(To::Left);
        line.undo();
        line.redo();
        assert_eq!(line.text(), "açã o1234");
        assert_eq!(line.text().as_ptr(), place);
        line.delete(To::Start);
        assert_eq!((line.text(), line.shown().as_ref()), ("", ""));
    }

    #[test]
    fn it_moves_by_words_and_to_both_ends() {
        let go = |to| move |line: &mut Line| line.go(to, false);
        after(
            "|node_modules, dist",
            go(To::WordRight),
            "node_modules|, dist",
        );
        after(
            "node_modules|, dist",
            go(To::WordRight),
            "node_modules, dist|",
        );
        after(
            "node_modules, dist|",
            go(To::WordLeft),
            "node_modules, |dist",
        );
        after(
            "node_modules, |dist",
            go(To::WordLeft),
            "|node_modules, dist",
        );
        after("minha-ap|i", go(To::WordLeft), "minha-|api");
        after("a |  ", go(To::WordRight), "a   |");
        after("ab|cd", go(To::Start), "|abcd");
        after("ab|cd", go(To::End), "abcd|");
    }

    #[test]
    fn shift_selects_and_an_arrow_leaves_the_selection() {
        after("ab|cd", |line| line.go(To::Right, true), "ab[c|d");
        after("ab|cd", |line| line.go(To::Start, true), "|ab[cd");
        let mut line = line("ab cd| ef");
        line.go(To::WordLeft, true);
        assert_eq!((line.selected(), line.is_reversed()), ("cd", true));
        line.go(To::Right, false);
        assert_eq!(shown(&line), "ab cd| ef");
        line.go(To::WordLeft, true);
        line.go(To::Left, false);
        assert_eq!(shown(&line), "ab |cd ef");
        line.select_all();
        assert!(line.is_all_selected());
        line.insert(None, "x");
        assert_eq!(shown(&line), "x|");
    }

    #[test]
    fn deleting_takes_the_selection_or_goes_from_the_caret() {
        after("ab|cd", |line| line.delete(To::Left), "a|cd");
        after("ab|cd", |line| line.delete(To::Right), "ab|d");
        after("ab cd| ef", |line| line.delete(To::WordLeft), "ab | ef");
        after("ab| cd ef", |line| line.delete(To::WordRight), "ab| ef");
        after("ab|cd", |line| line.delete(To::Start), "|cd");
        after("ab|cd", |line| line.delete(To::End), "ab|");
        let mut line = line("a|bcd");
        line.go(To::Right, true);
        line.go(To::Right, true);
        line.delete(To::Start);
        assert_eq!(shown(&line), "a|d");
    }

    #[test]
    fn the_pointer_selects_characters_words_or_all() {
        let mut line = line("one two three|");
        line.press(5, By::Character);
        line.drag(7);
        assert_eq!(shown(&line), "one t[wo| three");
        line.drag(2);
        assert_eq!(shown(&line), "on|e t[wo three");
        line.press_on(8);
        assert_eq!(shown(&line), "one t[wo |three");
        line.press(5, By::Word);
        assert_eq!(line.selected(), "two");
        line.drag(9);
        assert_eq!(line.selected(), "two three");
        // The word it began with stays.
        line.drag(1);
        assert_eq!(shown(&line), "|one two[ three");
        line.press(3, By::All);
        assert!(line.is_all_selected());
        // Not into a character that is made of several.
        let mut line = Line::new("a\u{303}b");
        line.press(1, By::Character);
        assert_eq!(line.caret(), 0);
        line.press(9, By::Word);
        assert_eq!(line.selected(), "a\u{303}b");
        Line::new("").press(0, By::Word);
    }

    #[test]
    fn a_composition_is_replaced_until_it_is_done() {
        // A dead key: the accent shows, then the letter that has it.
        let mut line = line("ol|!");
        line.compose(None, "´", None);
        assert_eq!(
            (shown(&line).as_str(), line.marked()),
            ("ol´|!", Some(2..4))
        );
        line.insert(None, "á");
        assert_eq!((shown(&line).as_str(), line.marked()), ("olá|!", None));
        line.undo();
        assert_eq!(shown(&line), "ol|!");

        // An input method with a caret of its own.
        line.compose(None, "にほ", Some(3..3));
        line.compose(None, "にほん", Some(0..9));
        assert_eq!(shown(&line), "ol[にほん|!");
        line.insert(None, "日本");
        assert_eq!(shown(&line), "ol日本|!");

        // One that is given up leaves nothing, and no step to undo.
        line.compose(None, "x", None);
        line.compose(None, "", None);
        assert_eq!((line.text(), line.marked()), ("ol日本!", None));
        line.undo();
        assert_eq!(line.text(), "ol!");

        // The accents of a key that is held: they replace the letter before.
        let mut line = Line::new("cafe");
        line.insert(Some(3..4), "é");
        assert_eq!(shown(&line), "café|");
    }

    #[test]
    fn undoing_goes_word_by_word_and_back() {
        let mut line = Line::new("");
        for letter in ["o", "n", "e", " ", "t", "w", "o"] {
            line.insert(None, letter);
        }
        line.delete(To::Left);
        line.delete(To::Left);
        line.paste("en");
        assert_eq!(line.text(), "one ten");
        let mut seen = Vec::new();
        for _ in 0..5 {
            line.undo();
            seen.push(line.text().to_owned());
        }
        assert_eq!(seen, ["one t", "one two", "one ", "", ""]);
        for _ in 0..9 {
            line.redo();
        }
        assert_eq!(shown(&line), "one ten|");
        line.undo();
        line.insert(None, "!");
        line.redo();
        assert_eq!(line.text(), "one t!");

        // What was selected is selected again.
        line.select(0..3);
        line.insert(None, "x");
        line.undo();
        assert_eq!(line.selected(), "one");

        // Another place is another step.
        let mut line = Line::new("ab");
        line.insert(None, "c");
        line.go(To::Start, false);
        line.insert(None, "d");
        line.undo();
        assert_eq!(line.text(), "abc");

        for _ in 0..2 * STEPS {
            line.paste("x");
        }
        assert_eq!(line.undo.len(), STEPS);
    }

    #[test]
    fn the_systems_count_in_utf16() {
        let line = Line::new("é👍a");
        assert_eq!(line.range_to_utf16(2..6), 1..3);
        assert_eq!(line.range_from_utf16(1..3), 2..6);
        // Half of a character, and too far.
        assert_eq!(line.range_from_utf16(2..99), 2..7);
        assert_eq!(range_from_utf16("", 0..1), 0..0);
        assert_eq!(range_from_utf16("abc", Range { start: 2, end: 1 }), 2..2);
    }
}
