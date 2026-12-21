//! `hidecore-bench`: measures container engines with the method in
//! `docs/BENCHMARKS.md` and writes the results as JSON.
//!
//! ```text
//! hidecore-bench host
//! hidecore-bench baseline --engine orbstack --yes
//! ```
//!
//! Today it covers the M0 baseline on macOS: cold start, container start,
//! and idle CPU and memory. The other scenarios join as hideCore can run them.

mod engines;
mod procs;
mod stats;

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use clap::{Parser, Subcommand, ValueEnum};
use hidecore_platform::Os;
use serde_json::{Value, json};

use engines::{Engine, EngineName, VZ_PROCESS};
use stats::Summary;

#[derive(Parser)]
#[command(version, about = "Measures container engines (docs/BENCHMARKS.md)")]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Prints this machine's facts, as results record them.
    Host,
    /// Measures one engine: cold start, container start, idle cost.
    Baseline(BaselineArgs),
}

#[derive(clap::Args)]
struct BaselineArgs {
    #[arg(long, value_enum)]
    engine: EngineName,
    /// Scenarios to run (all by default).
    #[arg(long, value_enum, value_delimiter = ',')]
    only: Vec<Scenario>,
    /// Cold starts to time. Each one stops the engine first.
    #[arg(long, default_value_t = 10)]
    cold_runs: usize,
    /// Container starts to time.
    #[arg(long, default_value_t = 20)]
    runs: usize,
    /// How long the idle scenario waits, in seconds.
    #[arg(long, default_value_t = 600)]
    idle: u64,
    /// A note recorded with the results, such as the engine's CPU and memory
    /// settings.
    #[arg(long, default_value = "")]
    note: String,
    /// Where results go.
    #[arg(long, default_value = "bench/results")]
    out: PathBuf,
    /// Confirms that the engine may be stopped and started: its running
    /// containers stop.
    #[arg(long)]
    yes: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum Scenario {
    ColdStart,
    ContainerStart,
    Idle,
}

const POLL: Duration = Duration::from_millis(100);
const START_TIMEOUT: Duration = Duration::from_secs(300);

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command {
        Cmd::Host => {
            println!("{:#}", host_json());
            Ok(())
        }
        Cmd::Baseline(args) => baseline(&args),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("hidecore-bench: {message}");
            ExitCode::FAILURE
        }
    }
}

fn host_json() -> Value {
    let host = hidecore_platform::detect();
    let model = (host.os == Os::Macos)
        .then(|| command_line("sysctl", &["-n", "hw.model"]))
        .flatten();
    let capabilities = host.capabilities();
    json!({ "model": model, "facts": host, "capabilities": capabilities })
}

fn baseline(args: &BaselineArgs) -> Result<(), String> {
    if hidecore_platform::detect().os != Os::Macos {
        return Err("the baseline runs on macOS only, for now".into());
    }
    let engine = Engine::get(args.engine);
    if !args.yes {
        return Err(format!(
            "this stops and starts {}, which stops its running containers; \
             quit every other engine, then run again with --yes",
            engine.label()
        ));
    }
    let wanted = |scenario| args.only.is_empty() || args.only.contains(&scenario);

    eprintln!("Starting {} to record its versions…", engine.label());
    wait_until_up(&engine)?;
    let mut results = serde_json::Map::new();

    if wanted(Scenario::ColdStart) {
        let samples = (1..=args.cold_runs)
            .map(|run| {
                eprintln!("cold start {run}/{}", args.cold_runs);
                cold_start(&engine)
            })
            .collect::<Result<Vec<_>, _>>()?;
        results.insert("cold_start".into(), json!(Summary::of("ms", samples)));
    }
    if wanted(Scenario::ContainerStart) {
        results.insert(
            "container_start".into(),
            json!(container_start(&engine, args.runs)?),
        );
    }
    if wanted(Scenario::Idle) {
        results.insert("idle".into(), idle(&engine, args.idle)?);
    }

    let host = host_json();
    let report = json!({
        "tool": concat!("hidecore-bench ", env!("CARGO_PKG_VERSION")),
        "date": today(),
        "note": args.note,
        "host": host,
        "engine": {
            "name": engine.label(),
            "version": engine.version(),
            "docker_engine": engine.server_version(),
        },
        "scenarios": results,
    });
    let path = write_report(&args.out, &host, engine.label(), &report)?;
    println!("{:#}", report["scenarios"]);
    eprintln!("Wrote {}", path.display());
    Ok(())
}

/// Starts the engine if needed and waits for its Docker API.
fn wait_until_up(engine: &Engine) -> Result<Duration, String> {
    let begin = Instant::now();
    if !engine.is_up() {
        let output = engine
            .start()
            .map_err(|e| format!("starting {}: {e}", engine.label()))?;
        if !output.status.success() {
            return Err(format!(
                "starting {} failed: {}",
                engine.label(),
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        while !engine.is_up() {
            if begin.elapsed() > START_TIMEOUT {
                return Err(format!("{} did not come up in time", engine.label()));
            }
            sleep(POLL);
        }
    }
    Ok(begin.elapsed())
}

/// Milliseconds from the start command to the first `docker info` that works,
/// with the engine fully stopped before.
fn cold_start(engine: &Engine) -> Result<f64, String> {
    let output = engine
        .stop()
        .map_err(|e| format!("stopping {}: {e}", engine.label()))?;
    if !output.status.success() {
        return Err(format!(
            "stopping {} failed: {}",
            engine.label(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let deadline = Instant::now() + Duration::from_secs(60);
    while engine.is_up() {
        if Instant::now() > deadline {
            return Err(format!("{} did not stop", engine.label()));
        }
        sleep(Duration::from_millis(500));
    }
    // Let the stop settle, so its tail does not count against the start.
    sleep(Duration::from_secs(5));
    Ok(wait_until_up(engine)?.as_secs_f64() * 1000.0)
}

fn container_start(engine: &Engine, runs: usize) -> Result<Summary, String> {
    eprintln!("container start: pulling alpine");
    docker_ok(engine, &["pull", "--quiet", "alpine"])?;
    for _ in 0..2 {
        docker_ok(engine, &["run", "--rm", "alpine", "true"])?;
    }
    let mut samples = Vec::with_capacity(runs);
    for run in 1..=runs {
        eprintln!("container start {run}/{runs}");
        let begin = Instant::now();
        docker_ok(engine, &["run", "--rm", "alpine", "true"])?;
        samples.push(begin.elapsed().as_secs_f64() * 1000.0);
    }
    Summary::of("ms", samples).ok_or_else(|| "no container runs".into())
}

/// CPU and memory of the engine's processes over a quiet period with no
/// containers.
fn idle(engine: &Engine, seconds: u64) -> Result<Value, String> {
    let running = engine
        .docker(&["ps", "--quiet"])
        .output()
        .map_err(|e| e.to_string())?;
    let containers = String::from_utf8_lossy(&running.stdout).lines().count();
    let mut markers = engine.process_markers.to_vec();
    markers.push(VZ_PROCESS);

    eprintln!("idle: waiting {seconds} s without touching the engine");
    let before = procs::matching(&procs::list().map_err(|e| e.to_string())?, &markers);
    let begin = Instant::now();
    sleep(Duration::from_secs(seconds));
    let wall = begin.elapsed().as_secs_f64();
    let after = procs::matching(&procs::list().map_err(|e| e.to_string())?, &markers);

    let footprints = procs::footprints(&after);
    let total: u64 = footprints.iter().map(|f| f.bytes).sum();
    Ok(json!({
        "seconds": wall,
        "running_containers": containers,
        "cpu_percent": procs::cpu_percent(&before, &after, wall),
        "footprint_bytes": total,
        "processes": footprints,
    }))
}

fn docker_ok(engine: &Engine, args: &[&str]) -> Result<(), String> {
    let output = engine
        .docker(args)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("docker {}: {e}", args.join(" ")))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "docker {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

fn command_line(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn write_report(out: &Path, host: &Value, engine: &str, report: &Value) -> Result<PathBuf, String> {
    let machine = host["model"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| host["facts"]["arch"].as_str().unwrap_or("unknown").into());
    let machine: String = machine
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    std::fs::create_dir_all(out).map_err(|e| format!("creating {}: {e}", out.display()))?;
    let base = format!("{}-{machine}-{engine}", today());
    let mut path = out.join(format!("{base}.json"));
    let mut n = 2;
    while path.exists() {
        path = out.join(format!("{base}-{n}.json"));
        n += 1;
    }
    let text = serde_json::to_string_pretty(report).expect("plain data") + "\n";
    std::fs::write(&path, text).map_err(|e| format!("writing {}: {e}", path.display()))?;
    Ok(path)
}

/// Today's date in UTC, as `YYYY-MM-DD`.
fn today() -> String {
    let days = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400);
    let (y, m, d) = civil_from_days(days as i64);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Days since 1970-01-01 to a calendar date (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
        assert_eq!(civil_from_days(20_808), (2026, 12, 21));
    }

    #[test]
    fn the_cli_is_well_formed() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
        let cli = Cli::parse_from([
            "hidecore-bench",
            "baseline",
            "--engine",
            "docker-desktop",
            "--only",
            "cold-start,idle",
        ]);
        let Cmd::Baseline(args) = cli.command else {
            panic!("expected baseline");
        };
        assert_eq!(args.engine, EngineName::DockerDesktop);
        assert_eq!(args.only, [Scenario::ColdStart, Scenario::Idle]);
        assert!(!args.yes);
    }
}
