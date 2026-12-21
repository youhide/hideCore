//! An engine's processes on macOS: their CPU time and memory footprint.

use std::collections::HashMap;
use std::process::Command;

use serde::Serialize;

#[derive(Clone, Debug, PartialEq)]
pub struct Process {
    pub pid: u32,
    /// CPU time used so far, in seconds.
    pub cpu_seconds: f64,
    /// The executable's path.
    pub command: String,
}

/// Every process, from `ps`.
pub fn list() -> std::io::Result<Vec<Process>> {
    let output = Command::new("ps")
        .args(["-axo", "pid=,time=,comm="])
        .output()?;
    Ok(parse_ps(&String::from_utf8_lossy(&output.stdout)))
}

/// The processes whose path contains any of `markers`.
pub fn matching(processes: &[Process], markers: &[&str]) -> Vec<Process> {
    processes
        .iter()
        .filter(|process| markers.iter().any(|m| process.command.contains(m)))
        .cloned()
        .collect()
}

fn parse_ps(text: &str) -> Vec<Process> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse().ok()?;
            let cpu_seconds = parse_cpu_time(fields.next()?)?;
            let command = fields.collect::<Vec<_>>().join(" ");
            Some(Process {
                pid,
                cpu_seconds,
                command,
            })
        })
        .collect()
}

/// Parses `ps`'s CPU time: `[[dd-]hh:]mm:ss.cc`.
pub fn parse_cpu_time(text: &str) -> Option<f64> {
    let (days, rest) = match text.split_once('-') {
        Some((days, rest)) => (days.parse::<f64>().ok()?, rest),
        None => (0.0, text),
    };
    let mut seconds = 0.0;
    for part in rest.split(':') {
        seconds = seconds * 60.0 + part.parse::<f64>().ok()?;
    }
    Some(days * 86_400.0 + seconds)
}

/// CPU used by a set of processes between two samples, as a percentage of
/// one core. Processes that appeared in between count in full.
pub fn cpu_percent(before: &[Process], after: &[Process], wall_seconds: f64) -> f64 {
    let earlier: HashMap<u32, f64> = before.iter().map(|p| (p.pid, p.cpu_seconds)).collect();
    let used: f64 = after
        .iter()
        .map(|p| p.cpu_seconds - earlier.get(&p.pid).copied().unwrap_or(0.0))
        .filter(|delta| *delta > 0.0)
        .sum();
    used / wall_seconds * 100.0
}

#[derive(Clone, Debug, Serialize)]
pub struct Footprint {
    pub pid: u32,
    pub command: String,
    pub bytes: u64,
}

/// The physical footprint of each process, from `footprint` (compressed and
/// swapped memory included, unlike RSS).
pub fn footprints(processes: &[Process]) -> Vec<Footprint> {
    processes
        .iter()
        .filter_map(|process| {
            let output = Command::new("footprint")
                .args(["-f", "bytes", "--noCategories", "-p"])
                .arg(process.pid.to_string())
                .output()
                .ok()?;
            Some(Footprint {
                pid: process.pid,
                command: process.command.clone(),
                bytes: parse_footprint(&String::from_utf8_lossy(&output.stdout))?,
            })
        })
        .collect()
}

fn parse_footprint(text: &str) -> Option<u64> {
    text.lines()
        .find_map(|line| line.trim().strip_prefix("phys_footprint:"))
        .and_then(|value| value.trim().trim_end_matches('B').trim().parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_times() {
        assert_eq!(parse_cpu_time("0:01.50"), Some(1.5));
        assert_eq!(parse_cpu_time("12:00.00"), Some(720.0));
        assert_eq!(parse_cpu_time("1:02:03.00"), Some(3723.0));
        assert_eq!(parse_cpu_time("2-00:00:01.00"), Some(172_801.0));
        assert_eq!(parse_cpu_time("soon"), None);
    }

    #[test]
    fn ps_lines() {
        let text = "    1   0:10.00 /sbin/launchd\n  812   1:00.25 /Applications/OrbStack.app/Contents/MacOS/OrbStack Helper\n";
        let processes = parse_ps(text);
        assert_eq!(processes.len(), 2);
        assert_eq!(processes[1].pid, 812);
        assert_eq!(processes[1].cpu_seconds, 60.25);
        assert!(processes[1].command.ends_with("OrbStack Helper"));
        let orb = matching(&processes, &["/OrbStack.app/"]);
        assert_eq!(orb.len(), 1);
    }

    #[test]
    fn cpu_between_samples() {
        let p = |pid, cpu_seconds| Process {
            pid,
            cpu_seconds,
            command: String::new(),
        };
        let before = [p(1, 10.0), p(2, 5.0)];
        let after = [p(1, 13.0), p(3, 1.0)];
        // 3 s for pid 1, 1 s for the new pid 3, over 100 s.
        assert!((cpu_percent(&before, &after, 100.0) - 4.0).abs() < 1e-9);
    }

    #[test]
    fn footprint_output() {
        let text = "=====\nzsh [1712]: 64-bit    Footprint: 1384448 B\n=====\n\nAuxiliary data:\n    phys_footprint: 1392640 B\n    phys_footprint_peak: 1449984 B\n";
        assert_eq!(parse_footprint(text), Some(1_392_640));
        assert_eq!(parse_footprint("nothing"), None);
    }
}
