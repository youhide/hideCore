//! An AppImage of hideCore, and the copy of hideCore that it keeps in the user's
//! folder (ADR 0029): for the program in front of it, and for updates.
#![cfg(target_os = "linux")]

pub mod copy;
pub mod image;
