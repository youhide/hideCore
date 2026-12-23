//! COPY of trees.sh and copies.sh: copies FROM to TO with the agent's own `copy::tree`.
//! Not built with hideCore: the `main.rs` of a crate of its own, with `hidecore-guest`
//! by its path as the only dependency, built with `--release`.
use std::os::fd::AsFd;
fn main() {
    let mut args = std::env::args_os().skip(1);
    let from = std::path::PathBuf::from(args.next().expect("from"));
    let to = std::path::PathBuf::from(args.next().expect("to"));
    let from = hidecore_guest::copy::folder(&from).unwrap();
    hidecore_guest::copy::tree(from.as_fd(), &to, &|id| id, &|| false).unwrap();
}
