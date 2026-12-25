//! What nothing uses: found first, with the space it takes, and deleted only as it was
//! shown.
//!
//! Docker has a `prune` for each kind, which decides again by itself what goes. It takes
//! a network that a stopped container needs to start again, and says what went only
//! afterward. So this asks Docker what there is, and deletes one by one.

use std::collections::BTreeSet;
use std::io;

use serde_json::Value;

use crate::answer::COUNT;
use crate::docker::{Engine, text};
use crate::model::{Container, ContainerState, Image, Network, Volume, array};
use crate::show;
use crate::work::{Part, Worker};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    /// Those that do not run.
    Containers,
    /// Those no container is made of, running or not.
    Images,
    /// Those no container mounts, running or not.
    Volumes,
    /// Those no container is in, running or not. Never Docker's own.
    Networks,
}

/// Something that nothing uses.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Unused {
    /// What Docker deletes it by.
    pub id: String,
    pub name: String,
    /// The bytes that come back, where they are known.
    pub size: Option<u64>,
    /// Whether it shares more with others, which comes back once they are gone too.
    pub shares: bool,
    /// Whether somebody may miss it: it has data under a name of the user's. It is only
    /// deleted if they choose it.
    pub precious: bool,
    /// All names of an image.
    pub tags: Vec<String>,
}

impl Unused {
    fn new(id: String, name: String, size: Option<u64>) -> Self {
        Self {
            id,
            name,
            size,
            ..Self::default()
        }
    }
}

/// What nothing uses now, by name.
pub fn find(engine: &Engine, what: What) -> io::Result<Vec<Unused>> {
    let mut unused = match what {
        What::Containers => containers(engine)?,
        What::Images => images(engine)?,
        What::Volumes => volumes(engine)?,
        What::Networks => networks(engine)?,
    };
    unused.sort_by(|one, other| one.name.cmp(&other.name));
    Ok(unused)
}

fn containers(engine: &Engine) -> io::Result<Vec<Unused>> {
    let list = engine.get_within("/containers/json", &[("all", "1"), ("size", "1")], COUNT)?;
    let ended = |one: &Container| {
        matches!(
            one.state,
            ContainerState::Created | ContainerState::Exited | ContainerState::Dead
        )
    };
    let each = array(&list).iter().map(|value| {
        let container = Container::read(value);
        // None for one that never wrote anything.
        let size = value["SizeRw"].as_u64().unwrap_or(0);
        (container, size)
    });
    Ok(each
        // Kubernetes sees to those of pods by itself.
        .filter(|(container, _)| ended(container) && container.pod().is_none())
        .map(|(container, size)| Unused::new(container.id, container.name, Some(size)))
        .collect())
}

fn images(engine: &Engine) -> io::Result<Vec<Unused>> {
    let used: BTreeSet<_> = all_containers(engine)?
        .into_iter()
        .map(|container| container.image_id)
        .collect();
    let list = engine.get_within("/images/json", &[("shared-size", "1")], COUNT)?;
    let each = array(&list).iter().map(|value| {
        let image = Image::read(value);
        // -1 when the engine did not count.
        let shared = value["SharedSize"].as_u64();
        let own = shared.map(|shared| image.size.saturating_sub(shared));
        (image, own, shared != Some(0))
    });
    Ok(each
        .filter(|(image, ..)| !used.contains(&image.id))
        .map(|(image, own, shares)| Unused {
            shares,
            // Whole where it has one: it is all that tells two of them apart here.
            name: match image.tags.first() {
                Some(tag) => tag.clone(),
                None => show::image(&image.id).to_owned(),
            },
            tags: image.tags,
            ..Unused::new(image.id, String::new(), own)
        })
        .collect())
}

fn volumes(engine: &Engine) -> io::Result<Vec<Unused>> {
    let used: BTreeSet<_> = all_containers(engine)?
        .into_iter()
        .flat_map(|container| container.volumes)
        .collect();
    let list = engine.get_within("/system/df", &[("type", "volume")], COUNT)?;
    let each = array(&list["Volumes"])
        .iter()
        // Docker counts too: it also knows of those the list has no names of.
        .filter(|value| value["UsageData"]["RefCount"].as_i64().unwrap_or(0) == 0)
        .map(|value| {
            let size = value["UsageData"]["Size"].as_u64();
            (Volume::read(value), size)
        });
    Ok(each
        .filter(|(volume, _)| !used.contains(&volume.name))
        .map(|(volume, size)| Unused {
            precious: !volume.is_anonymous(),
            ..Unused::new(volume.name.clone(), volume.name, size)
        })
        .collect())
}

fn networks(engine: &Engine) -> io::Result<Vec<Unused>> {
    let used: BTreeSet<_> = all_containers(engine)?
        .into_iter()
        .flat_map(|container| container.networks)
        .collect();
    let list = engine.get("/networks", &[])?;
    let is_plain = |value: &&Value| {
        // The others are Swarm's, whose services are no containers of this list.
        let is_local =
            text(&value["Scope"]) == "local" && text(&value["Name"]) != "docker_gwbridge";
        is_local && !value["ConfigOnly"].as_bool().unwrap_or(false)
    };
    Ok(array(&list)
        .iter()
        .filter(is_plain)
        .map(Network::read)
        .filter(|network| !network.is_builtin() && !used.contains(&network.name))
        .map(|network| Unused::new(network.id, network.name, None))
        .collect())
}

fn all_containers(engine: &Engine) -> io::Result<Vec<Container>> {
    let list = engine.get("/containers/json", &[("all", "1")])?;
    Ok(array(&list).iter().map(Container::read).collect())
}

/// Deletes `chosen`, but not what is used again since it was shown. It goes on after one
/// that Docker keeps: the error is about all of them, and comes at the end.
pub fn delete(engine: &Engine, what: What, chosen: &[Unused], worker: &Worker) -> io::Result<()> {
    let still: BTreeSet<_> = find(engine, what)?.into_iter().map(|one| one.id).collect();
    let total = chosen.len() as u64;
    let mut kept = Vec::new();
    for (done, one) in chosen.iter().enumerate() {
        if worker.is_stopped() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        worker.part(Part::Items {
            done: done as u64,
            total,
        });
        let result = if still.contains(&one.id) {
            delete_one(engine, what, one)
        } else {
            Err(io::Error::other("it is in use again, or gone"))
        };
        match result {
            Ok(()) => worker.say(format!("Deleted {}", one.name)),
            Err(error) => {
                worker.say(format!("Kept {}: {error}", one.name));
                kept.push(format!("{}: {error}", one.name));
            }
        }
    }
    worker.part(Part::Items { done: total, total });
    match &kept[..] {
        [] => Ok(()),
        [one] => Err(io::Error::other(one.clone())),
        [first, ..] => Err(io::Error::other(format!(
            "{} of {total} are still there. The first is {first}",
            kept.len()
        ))),
    }
}

/// Never by force: Docker keeps what is used after all.
fn delete_one(engine: &Engine, what: What, one: &Unused) -> io::Result<()> {
    let folder = match what {
        What::Containers => "containers",
        What::Images => "images",
        What::Volumes => "volumes",
        What::Networks => "networks",
    };
    let names = if one.tags.is_empty() {
        std::slice::from_ref(&one.id)
    } else {
        &one.tags
    };
    names
        .iter()
        .try_for_each(|name| engine.delete(&format!("/{folder}/{name}"), &[]))
}
