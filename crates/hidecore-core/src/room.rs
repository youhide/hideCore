//! Room on the computer's own disk, where the engine's is. An engine whose disk cannot grow any
//! more fails in the middle of a write: Windows even takes the whole disk away from it.

/// Less than this is little.
pub const LITTLE: u64 = 3 << 30;
/// This much is enough again. More than [`LITTLE`], so that it is not said over and over.
const ENOUGH: u64 = 4 << 30;

/// What is said while there is little.
pub const TEXT: &str = "This computer's disk has less than 3 GB left. When it is full, containers \
                        fail, and what they were writing may be lost.";

/// Whether `free` bytes are little, after it `was` or was not.
pub fn is_little(free: u64, was: bool) -> bool {
    free < if was { ENOUGH } else { LITTLE }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_not_said_over_and_over() {
        assert!(!is_little(5 << 30, false));
        assert!(!is_little(LITTLE, false));
        assert!(is_little(LITTLE - 1, false));
        assert!(is_little(LITTLE + 1, true));
        assert!(!is_little(ENOUGH, true));
        assert!(TEXT.contains(&format!("{} GB", LITTLE >> 30)));
    }
}
