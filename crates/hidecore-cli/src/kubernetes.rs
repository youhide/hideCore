//! `hidecore kubernetes` (ADR 0038).

use std::io::{self, IsTerminal, Write};

use clap::Subcommand;
use hidecore_client::kubernetes::{self, before_delete, before_off};
use hidecore_client::pods::answers;
use hidecore_client::show::Size;
use hidecore_core::kubernetes::{Kubernetes, NAME, State, VERSION};
use hidecore_core::paths::Paths;

use crate::machines::{Line, connect};

#[derive(Subcommand)]
pub enum KubernetesCommand {
    /// Turns Kubernetes on: a cluster of one node, on hideCore's Docker. It is on again
    /// whenever the engine starts, until you turn it off. The first time downloads k3s.
    On {
        /// Do not ask first, where this computer has to be changed for it.
        #[cfg(target_os = "linux")]
        #[arg(long)]
        yes: bool,
    },
    /// Turns it off, and stops its pods. The cluster and its volumes are kept.
    Off {
        /// Delete the cluster too, with everything in it and its volumes.
        #[arg(long)]
        delete: bool,
        /// Do not ask first.
        #[arg(long)]
        yes: bool,
    },
    /// Turns it off and deletes the cluster, with everything in it and its volumes.
    Delete {
        /// Do not ask first.
        #[arg(long)]
        yes: bool,
    },
    /// Whether it is on, and how to reach it.
    Status,
    /// Has this computer let the engine have it, which may ask for the password. Turning it on
    /// does the same: this is for the app, which asks the user itself.
    #[cfg(target_os = "linux")]
    #[command(hide = true)]
    Allow {
        /// Do not ask before the engine starts again.
        #[arg(long)]
        yes: bool,
    },
    /// Takes that back once the cluster is gone.
    #[cfg(target_os = "linux")]
    #[command(hide = true)]
    TakeBack,
}

pub fn run(command: KubernetesCommand, paths: &Paths) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    if let KubernetesCommand::TakeBack = command {
        return crate::service::take_back_from_root();
    }
    let mut client = connect(paths)?;
    let now = kubernetes::look(&mut client)?;
    match command {
        KubernetesCommand::On {
            #[cfg(target_os = "linux")]
            yes,
        } => {
            #[cfg(target_os = "linux")]
            if !crate::service::allow_kubernetes(&mut client, paths, yes)? {
                println!("Kubernetes stays off.");
                return Ok(());
            }
            let mut line = Line::default();
            let on = kubernetes::turn_on(&mut client, |progress| line.show(&progress));
            line.end();
            on?;
            #[cfg(unix)]
            offer_kubectl(paths);
            // The other connection was the turning on's.
            say(&kubernetes::look(&mut connect(paths)?)?);
        }
        KubernetesCommand::Off { delete: true, yes } | KubernetesCommand::Delete { yes } => {
            let room = kubernetes::room(&mut client)?;
            if !yes && !go_on(&before_delete(&now, room))? {
                println!("Nothing deleted.");
                return Ok(());
            }
            kubernetes::delete(&mut client)?;
            println!("The cluster is gone, and Kubernetes is off.");
            #[cfg(target_os = "linux")]
            crate::service::take_back_kubernetes(yes)?;
        }
        KubernetesCommand::Off { delete: false, yes } => {
            if !yes && now.cluster.pods > 0 && !go_on(&before_off(&now))? {
                println!("Kubernetes stays on.");
                return Ok(());
            }
            kubernetes::turn_off(&mut client)?;
            println!("Kubernetes is off.");
        }
        #[cfg(target_os = "linux")]
        KubernetesCommand::Allow { yes } => {
            if !crate::service::allow_kubernetes(&mut client, paths, yes)? {
                println!("Nothing changed.");
            }
        }
        #[cfg(target_os = "linux")]
        KubernetesCommand::TakeBack => unreachable!("done above"),
        KubernetesCommand::Status => {
            say(&now);
            if let Some(room) = kubernetes::room(&mut client)? {
                println!("It takes {} on the disk.", Size(room.all()));
                if now.cluster.state == State::Off && !now.wanted {
                    println!("To delete the cluster: hidecore kubernetes delete");
                }
            }
        }
    }
    Ok(())
}

/// Fetches `kubectl` if the user has none. The cluster is on without it.
#[cfg(unix)]
fn offer_kubectl(paths: &Paths) {
    use hidecore_client::terminal::{Found, folder};
    use hidecore_core::machine::Progress;

    let mut line = Line::default();
    let mut begun = false;
    let home = paths.expand("~");
    let found = hidecore_update::kubectl::offer(&paths.data_dir, &home, &mut |done, total| {
        if !std::mem::replace(&mut begun, true) {
            line.show(&Progress::Step {
                text: "Downloading kubectl".to_owned(),
            });
        }
        line.show(&Progress::Bytes { done, total });
    });
    line.end();
    let ours = folder(&paths.data_dir).join("kubectl");
    match found {
        Ok(Found::Ours { new: true }) => {
            println!("Terminals that you open from now on have kubectl.");
        }
        Ok(Found::No) if ours.exists() => println!("kubectl is at {}.", ours.display()),
        Ok(_) => {}
        Err(error) => println!("There is no kubectl here, and it could not be fetched: {error}"),
    }
}

fn say(now: &Kubernetes) {
    println!("Kubernetes ({VERSION}) is {}.", kubernetes::state(now));
    if let Some(trouble) = &now.trouble {
        println!("{trouble}");
    } else if let (State::On, Some(port)) = (&now.cluster.state, now.port) {
        println!(
            "It answers on localhost, port {port}: kubectl --context {NAME} get pods -A lists all \
             that runs in it."
        );
    }
    for port in &now.ports {
        let service = format!("{}/{}", port.namespace, port.name);
        match answers(port) {
            Ok(at) => println!("The service {service} answers at {at}."),
            Err(why) => println!("The service {service} is not on this computer. {why}"),
        }
    }
}

fn go_on(what: &str) -> io::Result<bool> {
    if !io::stdin().is_terminal() {
        println!("{what}\nThere is no terminal to ask in: --yes answers.");
        return Ok(false);
    }
    print!("{what}\nGo on? [y/N] ");
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(matches!(answer.trim(), "y" | "Y" | "yes"))
}
