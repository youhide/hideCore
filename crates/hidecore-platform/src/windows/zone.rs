//! The computer's time zone.

use windows_sys::Win32::Globalization::{UErrorCode, ucal_getDefaultTimeZone};

/// As the rest of the world calls it, such as `America/Sao_Paulo`. Windows has names of its
/// own, and in its ICU the list of which is which.
pub fn zone() -> Option<String> {
    let mut name = [0u16; 128];
    let mut error: UErrorCode = 0;
    // SAFETY: the buffer has as many characters as are said.
    let len = unsafe { ucal_getDefaultTimeZone(name.as_mut_ptr(), name.len() as i32, &mut error) };
    // Below zero it only warns.
    if error > 0 {
        return None;
    }
    let name = String::from_utf16(name.get(..usize::try_from(len).ok()?)?).ok()?;
    (!name.is_empty() && name != "Etc/Unknown").then_some(name)
}

#[cfg(test)]
mod tests {
    #[test]
    fn it_has_a_name_that_others_know() {
        let zone = super::zone().unwrap();
        assert!(zone == "UTC" || zone.contains('/'), "{zone}");
        assert!(!zone.contains(' '), "{zone}");
    }
}
