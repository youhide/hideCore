//! The copy itself is tested between two real engines, each test with its
//! own: they need Linux, root, `dockerd` and a registry, so they run only
//! when asked:
//!
//! ```text
//! cargo test -p hidecore-client -- --ignored engines
//! ```

use super::*;

#[test]
fn images_are_known_by_their_tags() {
    let image = image(&json!({
        "Id": "sha256:1",
        "RepoTags": ["a:1", "localhost:5000/b:2", "c@sha256:1", "<none>:<none>"],
        "Size": 5,
        "Manifests": [
            { "ID": "m1", "Kind": "image", "Available": true },
            { "ID": "m2", "Kind": "image", "Available": false },
            { "ID": "m3", "Kind": "attestation", "Available": true },
        ],
    }));
    assert_eq!(image.tags, ["a:1", "localhost:5000/b:2"]);
    assert_eq!(image.platforms, BTreeSet::from(["m1".to_owned()]));
    // Docker answers null for an image without any.
    assert!(
        super::image(&json!({ "Id": "x", "RepoTags": null }))
            .tags
            .is_empty()
    );
}

#[test]
fn the_same_image_in_two_stores() {
    let image = |id: &str, layer: &str| {
        json!({
            "Id": id, "Created": "2026-01-01T00:00:00Z", "Architecture": "arm64", "Os": "linux",
            "Config": { "Cmd": ["sh"] }, "RootFS": { "Type": "layers", "Layers": [layer] },
        })
    };
    assert!(same_image(&image("1", "a"), &image("2", "a")));
    assert!(!same_image(&image("1", "a"), &image("2", "b")));
    // Images without layers would all look alike.
    assert!(!same_image(&json!({ "Id": "1" }), &json!({ "Id": "2" })));
}

#[test]
fn sources_come_from_docker_contexts() {
    let home = tempfile::tempdir().unwrap();
    let docker_config = home.path().join(".docker");
    let find = |from: &str| find_source(from, &docker_config, home.path());
    // Without its context, an engine is where it usually is.
    assert_eq!(
        find("docker-desktop").unwrap(),
        (
            "Docker Desktop".to_owned(),
            home.path().join(".docker/run/docker.sock")
        )
    );
    assert!(find("nothing-like-it").is_err());
    // Docker's own, which no file describes.
    let default = ("Docker".to_owned(), PathBuf::from(context::DEFAULT));
    assert_eq!(find("default").unwrap(), default);
    context::install(&docker_config, Path::new("/run/other.sock")).unwrap();
    assert_eq!(
        find(context::NAME).unwrap().1,
        PathBuf::from("/run/other.sock")
    );
}

#[cfg(unix)]
#[test]
fn the_engines_on_this_machine() {
    use std::os::unix::net::UnixListener;

    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let docker_config = home.join(".docker");
    let ours = home.join("ours.sock");
    let _ours = UnixListener::bind(&ours).unwrap();
    // The machine that runs the tests may have an engine at the usual place.
    let found = |used| {
        let mut sources = sources(&docker_config, home, &ours, used);
        sources.retain(|source| source.socket.starts_with(home));
        let named = sources.into_iter();
        let named = named.map(|source| (source.name, source.runs, source.used));
        named.collect::<Vec<_>>()
    };
    assert_eq!(found(None), []);

    // One that left a folder, and one that runs.
    std::fs::create_dir_all(home.join(".orbstack/run")).unwrap();
    std::fs::create_dir_all(home.join(".colima/default")).unwrap();
    let colima = home.join(".colima/default/docker.sock");
    let _colima = UnixListener::bind(&colima).unwrap();
    let named = |name: &str, runs, used| (name.to_owned(), runs, used);
    assert_eq!(found(None), [named("Colima", true, false)]);
    // The user had the first.
    assert_eq!(
        found(Some("orbstack")),
        [named("OrbStack", false, true), named("Colima", true, false)]
    );
    assert_eq!(found(Some("gone")), [named("Colima", true, false)]);

    // hideCore's own socket, and one found already, under another name.
    std::fs::create_dir_all(home.join(".rd")).unwrap();
    std::os::unix::fs::symlink(&ours, home.join(".rd/docker.sock")).unwrap();
    std::fs::create_dir_all(home.join(".docker/run")).unwrap();
    std::os::unix::fs::symlink(&colima, home.join(".docker/run/docker.sock")).unwrap();
    let names: Vec<_> = found(None).into_iter().map(|(name, ..)| name).collect();
    assert_eq!(names, ["Docker Desktop"]);
}

#[test]
fn how_far_a_copy_is() {
    let item = |name: &str, size| Item {
        kind: Kind::Volume,
        name: name.to_owned(),
        size,
    };
    let (large, tag, small) = (
        item("large", Some(80)),
        item("tag", None),
        item("small", Some(20)),
    );
    let mut tally = Tally {
        items: 3,
        total: 100,
        ..Tally::default()
    };
    assert_eq!(tally.part(), 0.);
    tally.hear(Event::Begins(large.clone()));
    tally.hear(Event::At(40));
    assert_eq!((tally.number, tally.part()), (1, 0.4));
    assert_eq!(tally.line(), "1 of 3: volume large, 40 B");
    // More than the source said does not run ahead.
    tally.hear(Event::At(90));
    assert_eq!(tally.part(), 0.8);
    tally.hear(Event::Copied(large, 30));
    assert_eq!(tally.part(), 0.8);
    tally.hear(Event::Begins(tag.clone()));
    tally.hear(Event::Copied(tag, 0));
    tally.hear(Event::Begins(small.clone()));
    tally.hear(Event::Failed(small, "no".to_owned()));
    assert_eq!((tally.number, tally.part()), (3, 1.));
}

#[cfg(target_os = "linux")]
mod engines {
    use std::collections::BTreeMap;
    use std::fs;
    use std::io::Write;
    use std::os::unix::fs::{FileExt, MetadataExt, PermissionsExt};
    use std::process::{Command, Stdio};

    use rustix::fs::{XattrFlags, lgetxattr, llistxattr, lsetxattr};

    use super::*;
    use crate::testing::{Daemon, FakeDaemon};
    use hidecore_core::model::EngineState;

    /// Plans and copies, as both the command line and the app do.
    fn migrate(
        source: &Side,
        target: &Side,
        control: &Path,
        anonymous_volumes: bool,
    ) -> io::Result<Report> {
        let plan = plan(source, target, anonymous_volumes)?;
        let never = AtomicBool::new(false);
        Ok(copy(source, target, control, &plan, &never, &mut |_| {}))
    }

    fn side(daemon: &Daemon, name: &str) -> Side {
        Side::connect(name, &daemon.socket()).unwrap()
    }

    /// Everything about a file that a copy must keep.
    #[derive(Debug, PartialEq, Eq)]
    struct Entry {
        mode: u32,
        owner: (u32, u32),
        size: u64,
        modified: (i64, i64),
        device: u64,
        links: u64,
        xattrs: BTreeMap<String, Vec<u8>>,
        content: Vec<u8>,
    }

    fn tree(root: &Path) -> BTreeMap<PathBuf, Entry> {
        let mut entries = BTreeMap::new();
        let mut paths = vec![root.to_path_buf()];
        while let Some(path) = paths.pop() {
            let meta = fs::symlink_metadata(&path).unwrap();
            let kind = meta.file_type();
            if kind.is_dir() {
                paths.extend(
                    fs::read_dir(&path)
                        .unwrap()
                        .map(|entry| entry.unwrap().path()),
                );
            }
            let content = if kind.is_symlink() {
                fs::read_link(&path)
                    .unwrap()
                    .into_os_string()
                    .into_encoded_bytes()
            } else if kind.is_file() {
                fs::read(&path).unwrap()
            } else {
                Vec::new()
            };
            let mut names = vec![0; 4096];
            let length = llistxattr(&path, &mut names).unwrap();
            let xattrs = names[..length]
                .split(|byte| *byte == 0)
                .filter(|name| !name.is_empty())
                .map(|name| {
                    let name = String::from_utf8(name.to_vec()).unwrap();
                    let mut value = vec![0; 4096];
                    let length = lgetxattr(&path, name.as_str(), &mut value).unwrap();
                    value.truncate(length);
                    (name, value)
                })
                .collect();
            entries.insert(
                path.strip_prefix(root).unwrap().to_path_buf(),
                Entry {
                    mode: meta.mode(),
                    owner: (meta.uid(), meta.gid()),
                    // A folder's own size depends on its file system.
                    size: if kind.is_dir() { 0 } else { meta.len() },
                    modified: (meta.mtime(), meta.mtime_nsec()),
                    device: meta.rdev(),
                    links: meta.nlink(),
                    xattrs,
                    content,
                },
            );
        }
        entries
    }

    fn run(program: &str, args: &[&str], dir: &Path) {
        let status = Command::new(program).args(args).current_dir(dir).status();
        assert!(status.unwrap().success(), "{program} {args:?}");
    }

    /// One of everything a volume can hold.
    fn fill(root: &Path) {
        fs::create_dir_all(root.join("folder/deep")).unwrap();
        fs::write(root.join("folder/deep/file"), "text").unwrap();
        fs::write(root.join("a name\nwith -- odd * bytes é"), "odd").unwrap();
        fs::write(root.join("-rf"), "a name like a flag").unwrap();
        fs::hard_link(root.join("folder/deep/file"), root.join("linked")).unwrap();
        std::os::unix::fs::symlink("folder/deep/file", root.join("symlink")).unwrap();
        std::os::unix::fs::symlink("/nowhere", root.join("dangling")).unwrap();
        std::os::unix::fs::lchown(root.join("symlink"), Some(33), Some(34)).unwrap();
        let sparse = fs::File::create(root.join("sparse")).unwrap();
        sparse.write_all_at(b"in the middle", 50_000_000).unwrap();
        sparse.set_len(100_000_000).unwrap();
        fs::write(root.join("setuid"), "x").unwrap();
        std::os::unix::fs::chown(root.join("setuid"), Some(70), Some(70)).unwrap();
        fs::set_permissions(root.join("setuid"), fs::Permissions::from_mode(0o4751)).unwrap();
        run("mkfifo", &["fifo"], root);
        run("mknod", &["device", "c", "1", "3"], root);
        let attribute = |file: &str, name: &str, value: &[u8]| {
            lsetxattr(root.join(file), name, value, XattrFlags::empty()).unwrap();
        };
        attribute("-rf", "user.note", b"kept\0whole");
        attribute("folder", "trusted.overlay.opaque", b"y");
        // cap_net_bind_service, as `setcap` writes it.
        let mut capability = [0; 20];
        capability[..8].copy_from_slice(&[1, 0, 0, 2, 0, 4, 0, 0]);
        attribute("-rf", "security.capability", &capability);
        // u::rw- u:1000:r-- g::r-- m::r-- o::---, as `setfacl` writes it.
        let mut acl = vec![2, 0, 0, 0];
        for (tag, permissions, id) in [
            (1u16, 6u16, u32::MAX),
            (2, 4, 1000),
            (4, 4, u32::MAX),
            (16, 4, u32::MAX),
            (32, 0, u32::MAX),
        ] {
            acl.extend(tag.to_le_bytes());
            acl.extend(permissions.to_le_bytes());
            acl.extend(id.to_le_bytes());
        }
        attribute("folder/deep/file", "system.posix_acl_access", &acl);
        // The volume's own folder, as PostgreSQL insists on.
        std::os::unix::fs::chown(root, Some(999), Some(999)).unwrap();
        fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
        run(
            "touch",
            &["-d", "2020-02-02 02:02:02.123456789", "folder"],
            root,
        );
    }

    fn everything(source: &Daemon, target: &Daemon) {
        source.image("one:1", "one");
        source.docker(&["tag", "one:1", "localhost:5000/team/one:latest"]);
        source.image("two:1", "two");
        source.image("two:1", "two again");
        source.image("there:1", "the source's");
        target.image("there:1", "the target's");

        source.docker(&[
            "volume", "create", "--label", "x=y", "--label", "z=", "full",
        ]);
        fill(&source.files("full"));
        source.docker(&["volume", "create", "empty"]);
        source.docker(&["volume", "create"]);
        let options = [
            "--opt",
            "type=tmpfs",
            "--opt",
            "device=tmpfs",
            "--opt",
            "o=size=1m",
        ];
        source.docker(&[&["volume", "create"], &options[..], &["memory"]].concat());
        source.docker(&["volume", "create", "there"]);
        fs::write(source.files("there").join("file"), "the source's").unwrap();
        target.docker(&["volume", "create", "there"]);
        fs::write(target.files("there").join("file"), "the target's").unwrap();

        let state = |daemon: &Daemon| {
            let format = "{{.Repository}}:{{.Tag}} {{.ID}}";
            let images = daemon.docker(&["image", "ls", "--all", "--format", format]);
            // Docker lists images of the same second in any order.
            let images: BTreeSet<_> = images.lines().map(str::to_owned).collect();
            let containers = daemon.docker(&["ps", "--all", "--quiet"]);
            (images, daemon.volumes(), containers)
        };
        let source_before = (state(source), tree(&source.files("full")));
        let target_before = state(target);
        let (from, to) = (side(source, "source"), side(target, "target"));
        let daemon = FakeDaemon::start(target, EngineState::Running);
        let control = &daemon.sockets().control;

        let planned = plan(&from, &to, false).unwrap();
        let items = planned.items();
        let images = items.iter().filter(|item| item.kind == Kind::Image);
        assert_eq!((images.count(), items.len()), (2, 5));
        assert_eq!(state(target), target_before, "a plan changes nothing");

        let report = migrate(&from, &to, control, false).unwrap();
        assert_eq!(report.failed, []);
        assert_eq!((report.images, report.volumes), (2, 3));
        assert_eq!(report.other_images, ["there:1"]);
        assert_eq!(report.volumes_there, ["there"]);
        assert_eq!(report.anonymous_volumes, 1);
        assert!(
            report.volume_bytes < 1_000_000,
            "the holes of the sparse file are not sent"
        );

        for tag in ["one:1", "localhost:5000/team/one:latest", "two:1"] {
            let inspect = |daemon: &Daemon| {
                let format = "{{json .RootFS}} {{json .Config}} {{.Created}}";
                daemon.docker(&["image", "inspect", "--format", format, tag])
            };
            assert_eq!(inspect(source), inspect(target));
        }
        let copy = tree(&target.files("full"));
        assert_eq!(copy.len(), source_before.1.len());
        for (path, entry) in &source_before.1 {
            assert!(copy[path] == *entry, "{path:?} differs");
        }
        assert_eq!(state(source), source_before.0);
        // Not `assert_eq`: it would print a hundred megabytes.
        assert!(tree(&source.files("full")) == source_before.1);
        let sparse = fs::metadata(target.files("full").join("sparse")).unwrap();
        assert!(sparse.blocks() * 512 < 1_000_000, "still sparse");
        for volume in ["full", "empty", "memory"] {
            let inspect = |daemon: &Daemon| {
                let format = "{{json .Labels}} {{json .Options}} {{.Driver}}";
                daemon.docker(&["volume", "inspect", "--format", format, volume])
            };
            assert_eq!(inspect(source), inspect(target));
        }
        let kept = fs::read_to_string(target.files("there").join("file")).unwrap();
        assert_eq!(kept, "the target's");
        assert_eq!(target.docker(&["ps", "--all", "--quiet"]), "");

        // Again: nothing to do, but the volume left out.
        let again = migrate(&from, &to, control, true).unwrap();
        assert_eq!(again.failed, []);
        assert_eq!((again.images, again.volumes), (0, 1));
        assert_eq!(again.images_there, 2);
        assert_eq!(again.volumes_there, ["empty", "full", "memory", "there"]);

        // One tag less is only a tag to add.
        target.docker(&["image", "rm", "one:1"]);
        let tagged = migrate(&from, &to, control, false).unwrap();
        assert_eq!((tagged.images, tagged.failed.len()), (1, 0));
        target.docker(&["image", "inspect", "one:1"]);

        assert!(plan(&from, &side(source, "itself"), false).is_err());
    }

    #[test]
    #[ignore = "starts two Docker engines"]
    fn everything_is_copied_once() {
        everything(&Daemon::start(&[]), &Daemon::start(&[]));
    }

    #[test]
    #[ignore = "starts two Docker engines"]
    fn everything_is_copied_from_the_older_image_store() {
        let older = ["--feature=containerd-snapshotter=false"];
        everything(&Daemon::start(&older), &Daemon::start(&[]));
    }

    /// Not a test: what [`an_interrupted_copy_starts_over`] kills.
    #[test]
    #[ignore = "runs inside another test"]
    fn interrupted() {
        let [Ok(source), Ok(target), Ok(control)] =
            ["MIGRATE_FROM", "MIGRATE_TO", "MIGRATE_CONTROL"].map(std::env::var)
        else {
            return;
        };
        let source = Side::connect("source", Path::new(&source)).unwrap();
        let target = Side::connect("target", Path::new(&target)).unwrap();
        migrate(&source, &target, Path::new(&control), false).unwrap();
    }

    #[test]
    #[ignore = "starts two Docker engines"]
    fn an_interrupted_copy_starts_over() {
        let (source, target) = (Daemon::start(&[]), Daemon::start(&[]));
        source.docker(&["volume", "create", "large"]);
        let files = source.files("large");
        run(
            "dd",
            &[
                "if=/dev/urandom",
                "of=data",
                "bs=1M",
                "count=700",
                "status=none",
            ],
            &files,
        );
        let (from, to) = (side(&source, "source"), side(&target, "target"));
        let daemon = FakeDaemon::start(&target, EngineState::Running);
        let control = &daemon.sockets().control;
        let halfway = || {
            fs::metadata(target.filling("large").join("data"))
                .is_ok_and(|meta| meta.len() > 1_000_000)
        };
        let wait_until_halfway = || {
            let deadline = Instant::now() + Duration::from_secs(120);
            while !halfway() {
                assert!(Instant::now() < deadline, "the copy never started");
                thread::sleep(Duration::from_millis(5));
            }
        };

        // Whatever goes wrong, the copy fails and leaves nothing behind.
        let append = || {
            let data = fs::File::options().append(true).open(files.join("data"));
            data.unwrap().write_all(b"more").unwrap();
        };
        let kill = || {
            let container = source.docker(&["ps", "--quiet"]);
            source.docker(&["kill", &container]);
        };
        let accidents: [(&str, &dyn Fn()); 3] = [
            ("changed during the copy", &append),
            ("reading it failed", &kill),
            ("hideCore stopped", &|| daemon.cut()),
        ];
        for (reason, accident) in accidents {
            let report = thread::scope(|scope| {
                let copy = scope.spawn(|| migrate(&from, &to, control, false).unwrap());
                wait_until_halfway();
                accident();
                copy.join().unwrap()
            });
            assert_eq!((report.volumes, report.failed.len()), (0, 1), "{report:?}");
            assert!(report.failed[0].1.contains(reason), "{report:?}");
            assert_eq!(target.volumes(), Vec::<String>::new());
        }

        // The user stops it: no failure, and nothing left behind.
        let stop = AtomicBool::new(false);
        let planned = plan(&from, &to, false).unwrap();
        let report = thread::scope(|scope| {
            let copy = scope.spawn(|| copy(&from, &to, control, &planned, &stop, &mut |_| {}));
            wait_until_halfway();
            stop.store(true, Ordering::Relaxed);
            copy.join().unwrap()
        });
        assert!(report.stopped);
        assert_eq!((report.volumes, report.failed.len()), (0, 0), "{report:?}");
        assert_eq!(target.volumes(), Vec::<String>::new());
        assert_eq!(target.docker(&["ps", "--all", "--quiet"]), "");

        // hidecore itself dies.
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "migrate::tests::engines::interrupted",
            ])
            .env("MIGRATE_FROM", source.socket())
            .env("MIGRATE_TO", target.socket())
            .env("MIGRATE_CONTROL", control)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        wait_until_halfway();
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(target.volumes(), Vec::<String>::new());

        // An older version left the volume, held by a container.
        target.image("old:1", "old");
        let create = |args: &[&str]| {
            let of = ["--volume", "large:/data", "old:1"];
            target.docker(&[&["create"], args, &of[..]].concat())
        };
        create(&["--label", &format!("{LABEL}=large")]);
        fs::write(target.files("large").join("stale"), "").unwrap();

        // While something else uses what was left, it is not touched.
        let user = create(&[]);
        let report = migrate(&from, &to, control, false).unwrap();
        assert_eq!(report.failed.len(), 1, "{report:?}");
        assert!(target.files("large").join("stale").exists());
        target.docker(&["rm", &user]);

        let report = migrate(&from, &to, control, false).unwrap();
        assert_eq!((report.volumes, report.failed.len()), (1, 0), "{report:?}");
        assert!(!target.files("large").join("stale").exists());
        run(
            "cmp",
            &["data", target.files("large").join("data").to_str().unwrap()],
            &files,
        );
        assert_eq!(target.docker(&["ps", "--all", "--quiet"]), "");
    }
}
