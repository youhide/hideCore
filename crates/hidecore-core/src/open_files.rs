//! What comes of a system that lets a program have few files open. Docker has a program
//! for each published port, which ends when it can open no more: the port is dead then,
//! while Docker still shows it, until the container starts again.

/// With as many, a port takes more connections at once than anybody has on a computer of
/// their own. systemd gives eight times that.
const ENOUGH: u64 = 65_536;

/// What `docker-proxy` opens for one connection.
const FOR_EACH: u64 = 6;

/// What to say of a system that lets no program have more than `most`. `None` is no limit.
pub fn too_few(most: Option<u64>) -> Option<String> {
    let most = most.filter(|most| *most < ENOUGH)?;
    let connections = most / FOR_EACH / 10 * 10;
    Some(format!(
        "This system lets a program open only {most} files. A port that a container publishes \
         takes about {connections} connections at once, and with more it stops answering until \
         the container starts again."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_low_limit_is_told() {
        let said = too_few(Some(4096)).unwrap();
        assert!(said.contains("4096 files") && said.contains("about 680 connections"));
        assert_eq!(too_few(Some(524_288)), None);
        assert_eq!(too_few(None), None);
    }
}
