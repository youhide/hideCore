/// A rectangle, in whatever it is counted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn is_empty(self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    pub fn right(self) -> i32 {
        self.x.saturating_add(self.width)
    }

    pub fn bottom(self) -> i32 {
        self.y.saturating_add(self.height)
    }

    /// What is in both. It may be empty.
    pub fn and(self, other: Self) -> Self {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        Self {
            x,
            y,
            width: self.right().min(other.right()).saturating_sub(x),
            height: self.bottom().min(other.bottom()).saturating_sub(y),
        }
    }

    /// The smallest one with both in it.
    pub fn around(self, other: Self) -> Self {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Self {
            x,
            y,
            width: self.right().max(other.right()).saturating_sub(x),
            height: self.bottom().max(other.bottom()).saturating_sub(y),
        }
    }

    pub fn meets(self, other: Self) -> bool {
        !self.and(other).is_empty()
    }

    pub fn moved(self, x: i32, y: i32) -> Self {
        Self {
            x: self.x.saturating_add(x),
            y: self.y.saturating_add(y),
            ..self
        }
    }

    /// The same place, counted in units that are `to / from` as large.
    pub fn scaled(self, to: i32, from: i32) -> Self {
        let down = |at: i32| (i64::from(at) * i64::from(to)).div_euclid(i64::from(from));
        let up = |at: i32| -(-i64::from(at) * i64::from(to)).div_euclid(i64::from(from));
        let fits = |at: i64| {
            i32::try_from(at.clamp(i32::MIN.into(), i32::MAX.into())).expect("just clamped")
        };
        let (x, y) = (fits(down(self.x)), fits(down(self.y)));
        Self {
            x,
            y,
            width: fits(up(self.right())).saturating_sub(x),
            height: fits(up(self.bottom())).saturating_sub(y),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_in_both_and_what_covers_it_in_other_units() {
        let one = Rect::new(-5, 0, 10, 10);
        assert_eq!(one.and(Rect::new(0, 5, 100, 100)), Rect::new(0, 5, 5, 5));
        assert!(!one.meets(Rect::new(5, 0, 1, 1)));
        // A program may name anything as its damage.
        let all = Rect::new(0, 0, i32::MAX, i32::MAX);
        assert_eq!(all.scaled(2, 1).and(one), Rect::new(0, 0, 5, 10));
        assert_eq!(all.moved(-3, 7).and(one), Rect::new(-3, 7, 8, 3));
        assert_eq!(Rect::new(-3, 1, 3, 2).scaled(1, 2), Rect::new(-2, 0, 2, 2));
        assert_eq!(Rect::new(1, 1, 2, 2).scaled(2, 1), Rect::new(2, 2, 4, 4));
    }
}
