//! Looks at the Docker of another computer as the app does, and says how long each thing
//! took to come: `far ssh://HOST[/SOCKET] [LOOKS]`. For `docs/spikes/remote-engines.md`.

#[cfg(unix)]
fn main() -> std::io::Result<()> {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use hidecore_client::live::Live;
    use hidecore_client::remote::{self, Address, State};

    remote::help();
    let mut arguments = std::env::args().skip(1);
    let address = arguments.next().expect("an address");
    let looks: usize = arguments
        .next()
        .map_or(4, |looks| looks.parse().expect("how many"));
    let address = Address::parse(&address).expect("an address over ssh");
    let within = std::env::temp_dir().join(format!("hidecore-far-{}", std::process::id()));
    let (tell, told) = mpsc::channel();
    let changed = tell.clone();
    let live = Live::far("far", address, &within, move || {
        let _ = changed.send(());
    })?;
    let mut begun = Instant::now();
    let say =
        |what: &str, begun: Instant| println!("{:>6} ms  {what}", begun.elapsed().as_millis());
    let (mut connected, mut lists, mut builds) = (false, false, false);
    while !(lists && builds) {
        if told.recv_timeout(Duration::from_secs(20)).is_err() {
            break;
        }
        let now = live.snapshot();
        let far = now.far.expect("it is far");
        if let State::Stuck(why) = &far.connection {
            return Err(std::io::Error::other(why.to_string()));
        }
        if !connected && far.connection == State::Connected {
            say("connected", begun);
            (connected, begun) = (true, Instant::now());
        }
        if !lists && now.loaded {
            lists = true;
            say(&format!("{} containers", now.containers.len()), begun);
        }
        if !builds && !now.builds.is_empty() {
            builds = true;
            say(&format!("{} builds", now.builds.len()), begun);
        }
    }
    let (tell, told) = mpsc::channel();
    begun = Instant::now();
    let looking = live.activity(move |sample| {
        let _ = tell.send(sample);
    });
    for _ in 0..looks {
        let sample = told.recv_timeout(Duration::from_secs(60)).expect("a look");
        say(
            &format!("a look at {} containers", sample.loads.len()),
            begun,
        );
        begun = Instant::now();
    }
    drop(looking);
    if let Some(build) = live.snapshot().builds.first() {
        begun = Instant::now();
        let building = live.build(&build.id);
        while !building.progress().ended {
            std::thread::sleep(Duration::from_millis(5));
        }
        let lines: usize = building
            .progress()
            .steps
            .iter()
            .map(|step| step.lines.len())
            .sum();
        say(&format!("{lines} lines of the last build"), begun);
    }
    Ok(())
}

#[cfg(not(unix))]
fn main() {}
