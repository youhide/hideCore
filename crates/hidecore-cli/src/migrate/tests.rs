//! The copy itself is tested between two real engines, each test with its
//! own: they need Linux, root, `dockerd` and a registry, so they run only
//! when asked:
//!
//! ```text
//! cargo test -p hidecore-cli -- --ignored engines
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
    assert!(find("colima").is_err());
    context::install(&docker_config, Path::new("/run/other.sock")).unwrap();
    assert_eq!(
        find(context::NAME).unwrap().1,
        PathBuf::from("/run/other.sock")
    );
}

#[test]
fn sizes_read_as_docker_s() {
    for (bytes, text) in [
        (0, "0 B"),
        (999, "999 B"),
        (1_000, "1.0 kB"),
        (99_960, "100 kB"),
        (999_600, "1.0 MB"),
        (1_234_567_890, "1.2 GB"),
    ] {
        assert_eq!(Size(bytes).to_string(), text);
    }
}

#[test]
fn only_the_end_of_the_complaints_is_kept() {
    let mut tail = Tail::default();
    tail.push(&[b'a'; 2000]);
    tail.push(b"the end\n");
    let text = tail.to_string();
    assert!(text.ends_with("the end") && text.len() < 1024);
}

#[cfg(target_os = "linux")]
mod engines {
    use std::collections::BTreeMap;
    use std::fs;
    use std::os::unix::fs::{FileExt, MetadataExt, PermissionsExt};
    use std::process::{Child, Command, Stdio};

    use rustix::fs::{XattrFlags, lgetxattr, llistxattr, lsetxattr};

    use super::*;

    /// A `dockerd` of the test's own.
    struct Daemon {
        dir: tempfile::TempDir,
        process: Child,
    }

    impl Daemon {
        fn start(flags: &[&str]) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let path = |name: &str| dir.path().join(name).display().to_string();
            let process = Command::new("dockerd")
                .args(["--data-root", &path("data"), "--exec-root", &path("exec")])
                .args(["--pidfile", &path("pid")])
                .args(["--host", &format!("unix://{}", path("docker.sock"))])
                .args(["--bridge=none", "--iptables=false", "--ip6tables=false"])
                .args(flags)
                .stdout(Stdio::null())
                .stderr(fs::File::create(path("log")).unwrap())
                .spawn()
                .expect("dockerd is installed");
            let daemon = Self { dir, process };
            let deadline = Instant::now() + Duration::from_secs(60);
            while Engine::connect(&daemon.socket()).is_err() {
                assert!(
                    Instant::now() < deadline,
                    "dockerd did not start: {}",
                    fs::read_to_string(daemon.dir.path().join("log")).unwrap()
                );
                thread::sleep(Duration::from_millis(100));
            }
            daemon
        }

        fn socket(&self) -> PathBuf {
            self.dir.path().join("docker.sock")
        }

        fn side(&self, name: &str) -> Side {
            Side::connect(name, &self.socket()).unwrap()
        }

        /// Runs the `docker` command, and returns what it printed.
        fn docker(&self, args: &[&str]) -> String {
            let output = Command::new("docker")
                .arg("--host")
                .arg(format!("unix://{}", self.socket().display()))
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "docker {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        }

        /// A volume's files, on the disk of this machine.
        fn files(&self, volume: &str) -> PathBuf {
            self.dir
                .path()
                .join("data/volumes")
                .join(volume)
                .join("_data")
        }

        /// An image with one file, made without a registry.
        fn image(&self, tag: &str, content: &str) {
            let context = tempfile::tempdir().unwrap();
            fs::write(context.path().join("file"), content).unwrap();
            fs::write(
                context.path().join("Dockerfile"),
                "FROM scratch\nCOPY file /\nLABEL a=b\nENV c=d\nCMD [\"/file\"]\n",
            )
            .unwrap();
            self.docker(&["build", "-q", "-t", tag, context.path().to_str().unwrap()]);
        }

        fn volumes(&self) -> Vec<String> {
            self.docker(&["volume", "ls", "-q"])
                .lines()
                .map(str::to_owned)
                .collect()
        }
    }

    impl Drop for Daemon {
        fn drop(&mut self) {
            // SIGTERM, so that it stops its containerd and unmounts.
            let _ = Command::new("kill")
                .arg(self.process.id().to_string())
                .status();
            let _ = self.process.wait();
        }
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
        let (from, to) = (source.side("source"), target.side("target"));

        let dry = Options {
            dry_run: true,
            ..Options::default()
        };
        let plan = migrate(&from, &to, dry).unwrap();
        assert_eq!((plan.images, plan.volumes), (2, 3));
        assert_eq!(state(target), target_before, "a dry run changes nothing");

        let report = migrate(&from, &to, Options::default()).unwrap();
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
        let all = Options {
            anonymous_volumes: true,
            ..Options::default()
        };
        let again = migrate(&from, &to, all).unwrap();
        assert_eq!(again.failed, []);
        assert_eq!((again.images, again.volumes), (0, 1));
        assert_eq!(again.images_there, 2);
        assert_eq!(again.volumes_there, ["empty", "full", "memory", "there"]);

        // One tag less is only a tag to add.
        target.docker(&["image", "rm", "one:1"]);
        let tagged = migrate(&from, &to, Options::default()).unwrap();
        assert_eq!((tagged.images, tagged.failed.len()), (1, 0));
        target.docker(&["image", "inspect", "one:1"]);

        assert!(migrate(&from, &source.side("itself"), dry).is_err());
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
        let (Ok(source), Ok(target)) = (std::env::var("MIGRATE_FROM"), std::env::var("MIGRATE_TO"))
        else {
            return;
        };
        let source = Side::connect("source", Path::new(&source)).unwrap();
        let target = Side::connect("target", Path::new(&target)).unwrap();
        let report = migrate(&source, &target, Options::default()).unwrap();
        report.print(&source.name, &target.name, false);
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
        let (from, to) = (source.side("source"), target.side("target"));
        let halfway = || {
            fs::metadata(target.files("large").join("data"))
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
        let kill = |daemon: &Daemon| {
            let container = daemon.docker(&["ps", "--quiet"]);
            daemon.docker(&["kill", &container]);
        };
        let accidents: [(&str, &dyn Fn()); 3] = [
            ("changed during the copy", &append),
            ("reading it failed", &|| kill(&source)),
            ("writing it failed", &|| kill(&target)),
        ];
        for (reason, accident) in accidents {
            let report = thread::scope(|scope| {
                let copy = scope.spawn(|| migrate(&from, &to, Options::default()).unwrap());
                wait_until_halfway();
                accident();
                copy.join().unwrap()
            });
            assert_eq!((report.volumes, report.failed.len()), (0, 1), "{report:?}");
            assert!(report.failed[0].1.contains(reason), "{report:?}");
            assert_eq!(target.volumes(), Vec::<String>::new());
        }

        // hidecore itself dies.
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "migrate::tests::engines::interrupted",
            ])
            .env("MIGRATE_FROM", source.socket())
            .env("MIGRATE_TO", target.socket())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        wait_until_halfway();
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(target.volumes(), ["large"]);
        fs::write(target.files("large").join("stale"), "").unwrap();

        // While something else uses what was left, it is not touched.
        let helper = target.docker(&["ps", "--all", "--quiet"]);
        let image = target.docker(&["inspect", "--format", "{{.Image}}", &helper]);
        let user = target.docker(&["create", "--volume", "large:/data", &image, "true"]);
        let report = migrate(&from, &to, Options::default()).unwrap();
        assert_eq!(report.failed.len(), 1, "{report:?}");
        assert!(target.files("large").join("stale").exists());
        target.docker(&["rm", &user]);

        let report = migrate(&from, &to, Options::default()).unwrap();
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
