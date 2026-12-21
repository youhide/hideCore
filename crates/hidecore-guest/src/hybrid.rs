//! Hybrid folders (ADR 0017): generated folders of a project (`node_modules`,
//! `target`) that containers keep on the data disk instead of the share.
//!
//! dockerd runs containers through this program, as its default OCI runtime.
//! It reads the container's bundle before `runc` does, adds a mount for each
//! hybrid folder the container's bind mounts reach, and becomes `runc`.

use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt, chown};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use hidecore_core::guest::BootConfig;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// This program's name when it is the runtime: a link in the base image.
pub const RUNTIME: &str = "hidecore-runtime";

const RUNC: &str = "/usr/local/bin/runc";

/// Where the docker environment keeps the folders: `data` with the contents
/// and `path` with the host's path, in a folder named after that path's hash.
const STORE: &str = "/var/lib/hidecore/hybrid";

/// The runtime's entry point.
pub fn runtime(args: &[String]) -> ExitCode {
    if let Some(bundle) = created_bundle(args)
        && let Err(error) = prepare(&bundle)
    {
        // The shim shows it as why the container does not start.
        eprintln!("hybrid folders: {error}");
        return ExitCode::FAILURE;
    }
    let error = Command::new(RUNC).args(args).exec();
    eprintln!("{RUNC}: {error}");
    ExitCode::FAILURE
}

/// The bundle, when the command makes a container from one.
fn created_bundle(args: &[String]) -> Option<PathBuf> {
    let command = args
        .iter()
        .position(|arg| arg == "create" || arg == "run")?;
    let mut rest = args[command + 1..].iter();
    while let Some(arg) = rest.next() {
        if arg == "--bundle" || arg == "-b" {
            return rest.next().map(PathBuf::from);
        }
        if let Some(bundle) = arg.strip_prefix("--bundle=") {
            return Some(bundle.into());
        }
    }
    Some(".".into())
}

fn prepare(bundle: &Path) -> io::Result<()> {
    let folders = BootConfig::from_kernel_args(&fs::read_to_string("/proc/cmdline")?).hybrid;
    if folders.is_empty() {
        return Ok(());
    }
    let file = bundle.join("config.json");
    let mut spec: Value = serde_json::from_slice(&fs::read(&file)?)?;
    let folders: Vec<PathBuf> = folders.into_iter().map(PathBuf::from).collect();
    if add_mounts(&mut spec, &folders, Path::new(STORE))? {
        fs::write(&file, serde_json::to_vec(&spec)?)?;
    }
    Ok(())
}

/// Adds a mount for every hybrid folder that a bind mount of the container
/// reaches, right after that mount: a mount the user put deeper stays on top.
fn add_mounts(spec: &mut Value, folders: &[PathBuf], store: &Path) -> io::Result<bool> {
    let id = |name: &str| {
        spec.pointer(&format!("/process/user/{name}"))
            .and_then(Value::as_u64)
            .and_then(|id| u32::try_from(id).ok())
            .unwrap_or(0)
    };
    let owner = (id("uid"), id("gid"));
    let Some(mounts) = spec.get_mut("mounts").and_then(Value::as_array_mut) else {
        return Ok(false);
    };
    let taken: Vec<PathBuf> = mounts
        .iter()
        .filter_map(|mount| mount["destination"].as_str().map(PathBuf::from))
        .collect();
    let mut all = Vec::with_capacity(mounts.len());
    let mut added = false;
    for mount in mounts.iter() {
        all.push(mount.clone());
        let (Some("bind"), Some(source), Some(destination)) = (
            mount["type"].as_str(),
            mount["source"].as_str(),
            mount["destination"].as_str(),
        ) else {
            continue;
        };
        for folder in folders {
            let Some(below) = below(Path::new(source), folder) else {
                continue;
            };
            let inside = if below.as_os_str().is_empty() {
                PathBuf::from(destination)
            } else {
                let inside = Path::new(destination).join(below);
                // The user mounts something of their own there.
                if taken.contains(&inside) {
                    continue;
                }
                inside
            };
            // The mount point, made here because runc cannot make it when
            // the project is mounted read-only.
            if !folder.is_dir() {
                fs::create_dir(folder)?;
            }
            all.push(json!({
                "destination": inside,
                "type": "bind",
                "source": kept(store, folder, owner)?,
                "options": ["rbind", "rprivate", "rw"],
            }));
            added = true;
        }
    }
    if added {
        *mounts = all;
    }
    Ok(added)
}

/// Where `folder` is below `source`; `None` when it is not, or when the
/// project is not there. Compares what the paths lead to, not their text: a
/// project may be mounted through a symlink, or in another letter case.
fn below(source: &Path, folder: &Path) -> Option<PathBuf> {
    let identity = |path: &Path| fs::metadata(path).map(|m| (m.dev(), m.ino())).ok();
    identity(folder.parent()?)?;
    let source = identity(source)?;
    folder
        .ancestors()
        .find(|above| identity(above) == Some(source))
        .and_then(|above| folder.strip_prefix(above).ok())
        .map(Path::to_owned)
}

/// The folder's place in the store. On the share every user owns what they
/// see and may write anywhere, so here everyone may write to the folder, and
/// while it is empty it belongs to whoever the container runs as.
fn kept(store: &Path, folder: &Path, (uid, gid): (u32, u32)) -> io::Result<PathBuf> {
    let entry = store.join(entry_name(folder));
    let data = entry.join("data");
    fs::create_dir_all(&data)?;
    fs::write(entry.join("path"), folder.as_os_str().as_encoded_bytes())?;
    if fs::read_dir(&data)?.next().is_none() {
        fs::set_permissions(&data, fs::Permissions::from_mode(0o777))?;
        chown(&data, Some(uid), Some(gid))?;
    }
    Ok(data)
}

fn entry_name(folder: &Path) -> String {
    Sha256::digest(folder.as_os_str().as_encoded_bytes())
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Deletes what the store keeps for folders no longer configured: they are
/// generated, and nothing else would ever free their space.
pub fn clean() {
    let folders = match fs::read_to_string("/proc/cmdline") {
        Ok(cmdline) => BootConfig::from_kernel_args(&cmdline).hybrid,
        Err(error) => {
            log!("hybrid folders: {error}");
            return;
        }
    };
    if let Err(error) = clean_store(Path::new(STORE), &folders) {
        log!("hybrid folders: {error}");
    }
}

fn clean_store(store: &Path, folders: &[String]) -> io::Result<()> {
    let wanted: Vec<String> = folders
        .iter()
        .map(|folder| entry_name(Path::new(folder)))
        .collect();
    let entries = match fs::read_dir(store) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        if !wanted.iter().any(|name| entry.file_name() == **name) {
            let path = fs::read_to_string(entry.path().join("path")).unwrap_or_default();
            log!("hybrid folders: {path} is no longer one, deleting its copy");
            fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Vec<String> {
        line.split(' ').map(String::from).collect()
    }

    #[test]
    fn finds_the_bundle_of_a_new_container() {
        let shim =
            "--root /run/runc --log /l.json --log-format json create --bundle /b --pid-file /p abc";
        assert_eq!(created_bundle(&args(shim)), Some("/b".into()));
        assert_eq!(
            created_bundle(&args("run --bundle=/b x")),
            Some("/b".into())
        );
        assert_eq!(created_bundle(&args("--root /run/runc start abc")), None);
        assert_eq!(created_bundle(&args("--version")), None);
    }

    fn bind(source: &Path, destination: &str) -> Value {
        json!({"type": "bind", "source": source, "destination": destination, "options": ["rbind"]})
    }

    fn destinations(spec: &Value) -> Vec<&str> {
        spec["mounts"]
            .as_array()
            .expect("mounts")
            .iter()
            .filter_map(|mount| mount["destination"].as_str())
            .collect()
    }

    #[test]
    fn adds_the_folder_where_the_project_is_mounted() {
        let dir = tempfile::tempdir().expect("a folder");
        let project = dir.path().join("app");
        fs::create_dir(&project).expect("makes the project");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&project, &link).expect("links");
        let store = dir.path().join("store");
        let folder = project.join("node_modules");
        let missing = dir.path().join("gone/node_modules");
        let user = json!({"uid": rustix::process::getuid().as_raw(), "gid": rustix::process::getgid().as_raw()});
        let run = |mounts: Vec<Value>| {
            let mut spec = json!({"process": {"user": user}, "mounts": mounts});
            add_mounts(&mut spec, &[folder.clone(), missing.clone()], &store).expect("adds");
            spec
        };

        // Through a symlink, from above, and before a deeper mount.
        let spec = run(vec![
            bind(&link, "/app"),
            bind(dir.path(), "/app/node_modules/x"),
        ]);
        assert_eq!(
            destinations(&spec),
            [
                "/app",
                "/app/node_modules",
                "/app/node_modules/x",
                "/app/node_modules/x/app/node_modules"
            ]
        );
        assert!(folder.is_dir(), "the mount point");
        let data = Path::new(spec["mounts"][1]["source"].as_str().expect("a source"));
        assert!(data.starts_with(&store) && data.is_dir());
        let mode = fs::metadata(data).expect("its metadata").mode();
        assert_eq!(mode & 0o777, 0o777, "every user writes, as on the share");

        // The folder mounted by itself.
        let spec = run(vec![bind(&folder, "/nm")]);
        assert_eq!(destinations(&spec), ["/nm", "/nm"]);

        // The user's own mount wins; a folder elsewhere changes nothing.
        let own = vec![
            bind(&project, "/app"),
            json!({"type": "bind", "source": "/", "destination": "/app/node_modules"}),
        ];
        assert_eq!(destinations(&run(own))[..2], ["/app", "/app/node_modules"]);
        let spec = run(vec![bind(&store, "/data")]);
        assert_eq!(destinations(&spec), ["/data"]);

        // Nothing is kept once the folder is no longer configured.
        let kept = folder.to_string_lossy().into_owned();
        clean_store(&store, &[kept]).expect("cleans");
        assert!(data.is_dir());
        clean_store(&store, &[]).expect("cleans");
        assert!(!data.exists());
    }
}
