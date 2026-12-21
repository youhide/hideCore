//! Prints what hideCore knows about this machine.
//!
//! ```text
//! cargo run -q -p hidecore-platform --example host          # for people
//! cargo run -q -p hidecore-platform --example host -- --json # for bench/
//! ```

fn main() {
    let host = hidecore_platform::detect();
    let caps = host.capabilities();
    if std::env::args().any(|arg| arg == "--json") {
        let report = serde_json::json!({ "host": host, "capabilities": caps });
        println!(
            "{}",
            serde_json::to_string_pretty(&report).expect("plain data")
        );
        return;
    }
    println!("OS:        {:?} {}", host.os, host.os_version);
    println!("Arch:      {:?}", host.arch);
    println!("CPUs:      {}", host.cpus);
    println!(
        "Memory:    {:.1} GiB",
        host.memory as f64 / f64::from(1 << 30)
    );
    println!("Engine:    {}", describe(&caps.engine));
    println!("Rosetta:   {}", describe(&caps.rosetta));
}

fn describe(support: &hidecore_platform::Support) -> String {
    match support {
        hidecore_platform::Support::Yes => "yes".into(),
        hidecore_platform::Support::NotNeeded(reason) => format!("not needed ({reason})"),
        hidecore_platform::Support::No(reason) => format!("no: {reason}"),
    }
}
