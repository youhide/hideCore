//! Who keeps the passwords of registries, in Docker's configuration.
//!
//! `credsStore` there names the program that does, for all of them, and `credHelpers` one for
//! a single registry. A login whose password is kept so is an empty entry in `auths`:
//! `"ghcr.io": {}`. Without either, Docker looks for the system's usual program, and finds
//! hideCore's, but only while `auths` has no entry at all. After one that was left behind it
//! writes the next password into the file, for everybody who gets to read it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::{context, terminal};

/// What comes before the name in Docker's configuration.
pub const KEEPER: &str = "docker-credential-";

/// The one that Docker finds by itself, without a name in its configuration.
#[cfg(target_os = "macos")]
pub const DETECTED: &str = "docker-credential-osxkeychain";
#[cfg(target_os = "linux")]
pub const DETECTED: &str = "docker-credential-secretservice";
#[cfg(windows)]
pub const DETECTED: &str = "docker-credential-wincred";

/// The program that Docker has the passwords kept by.
pub fn keeper_in_use(docker_config: &Path) -> Option<String> {
    let store = config(docker_config)?
        .get("credsStore")?
        .as_str()?
        .to_owned();
    (!store.is_empty()).then(|| format!("{KEEPER}{store}"))
}

/// Has Docker ask no more for a program that is in none of `folders`: every `docker pull`
/// would fail.
pub fn leave_none_but_in(docker_config: &Path, folders: &[PathBuf]) -> io::Result<()> {
    let Some(name) = keeper_in_use(docker_config) else {
        return Ok(());
    };
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    if folders.iter().any(|folder| folder.join(&file).exists()) {
        return Ok(());
    }
    context::change(docker_config, |config| {
        config.remove("credsStore");
        forget_empty(config);
    })
}

/// Has Docker look for the system's usual program again, where nothing but empty entries of
/// an engine that is gone keeps it from that. A password in the file stays there, and then
/// so does all else.
pub fn have_docker_look(docker_config: &Path) -> io::Result<()> {
    let Some(config) = config(docker_config) else {
        return Ok(());
    };
    let is_set = |key: &str| match config.get(key) {
        None | Some(Value::Null) => false,
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Object(entries)) => !entries.is_empty(),
        // Nothing that Docker writes.
        Some(_) => true,
    };
    if is_set("credsStore") || is_set("credHelpers") {
        return Ok(());
    }
    match config.get("auths").and_then(Value::as_object) {
        Some(logins) if !logins.is_empty() && logins.values().all(is_empty) => {
            context::change(docker_config, forget_empty)
        }
        _ => Ok(()),
    }
}

/// hideCore's own such program, where Docker looks for it.
fn own_keeper(data_dir: &Path) -> Option<PathBuf> {
    if cfg!(windows) {
        let exe = std::env::current_exe().ok()?;
        let app = exe.ancestors().nth(2)?;
        let bin = app.join("docker").join("bin");
        return Some(bin.join(format!("{DETECTED}.exe"))).filter(|keeper| keeper.exists());
    }
    let link = terminal::folder(data_dir).join(DETECTED);
    Some(link).filter(|link| terminal::is_ours(link) && link.exists())
}

/// For the daemon, which the system starts at a login without `hidecore start`, also after
/// a package was upgraded: [`have_docker_look`], if hideCore's program is what Docker finds.
pub fn after_login(docker_config: &Path, data_dir: &Path) -> io::Result<()> {
    match own_keeper(data_dir) {
        Some(_) => have_docker_look(docker_config),
        None => Ok(()),
    }
}

fn is_empty(login: &Value) -> bool {
    login.as_object().is_some_and(Map::is_empty)
}

/// Those of a registry with a program of its own are not left behind.
fn forget_empty(config: &mut Map<String, Value>) {
    let helpers = config.get("credHelpers").and_then(Value::as_object);
    let helpers = helpers.cloned().unwrap_or_default();
    if let Some(Value::Object(logins)) = config.get_mut("auths") {
        logins.retain(|registry, login| !is_empty(login) || helpers.contains_key(registry));
        if logins.is_empty() {
            config.remove("auths");
        }
    }
}

fn config(docker_config: &Path) -> Option<Value> {
    let text = fs::read_to_string(docker_config.join("config.json")).ok()?;
    serde_json::from_str(&text).ok()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    struct Docker(tempfile::TempDir);

    impl Docker {
        fn with(text: &str) -> Self {
            let folder = tempfile::tempdir().unwrap();
            fs::write(folder.path().join("config.json"), text).unwrap();
            Self(folder)
        }

        fn text(&self) -> String {
            fs::read_to_string(self.0.path().join("config.json")).unwrap()
        }

        fn json(&self) -> Value {
            serde_json::from_str(&self.text()).unwrap()
        }
    }

    #[test]
    fn docker_looks_again_after_an_engine_that_left_empty_logins() {
        let docker = Docker::with(
            r#"{"auths":{"ghcr.io":{},"example.org":{}},"credsStore":"","currentContext":"mine"}"#,
        );
        have_docker_look(docker.0.path()).unwrap();
        assert_eq!(
            docker.json(),
            json!({"credsStore": "", "currentContext": "mine"})
        );
    }

    #[test]
    fn a_file_with_nothing_to_take_away_is_not_written() {
        for text in [
            "",
            "{}",
            "not JSON",
            r#"{"auths":{}}"#,
            // The logins of who has such a program: `docker login` goes by them.
            r#"{"auths":{"ghcr.io":{}},"credsStore":"pass"}"#,
            r#"{"auths":{"ghcr.io":{}},"credHelpers":{"ghcr.io":"pass"}}"#,
            // Docker would not look with these either.
            r#"{"auths":{"ghcr.io":{},"example.org":{"auth":"YTpi"}}}"#,
            r#"{"auths":{"example.org":{"identitytoken":"x"}}}"#,
            r#"{"auths":{"example.org":{"email":"a@example.org"}}}"#,
            r#"{"auths":{"example.org":{"unknown":null}}}"#,
            r#"{"auths":{"example.org":null}}"#,
        ] {
            let docker = Docker::with(text);
            have_docker_look(docker.0.path()).unwrap();
            assert_eq!(docker.text(), text);
        }
        let nobody = tempfile::tempdir().unwrap();
        have_docker_look(nobody.path()).unwrap();
        assert!(!nobody.path().join("config.json").exists());
    }

    #[test]
    fn leaving_takes_the_keeper_and_the_empty_logins_and_no_password() {
        let docker = Docker::with(
            r#"{"auths":{"ghcr.io":{},"own.example.org":{},
                "a.example.org":{"auth":"YTpi"},"b.example.org":{"identitytoken":"x"},
                "c.example.org":{"email":"c@example.org"},"d.example.org":{"unknown":[1]}},
                "credHelpers":{"own.example.org":"pass"},"credsStore":"gone"}"#,
        );
        leave_none_but_in(docker.0.path(), &[]).unwrap();
        assert_eq!(
            docker.json(),
            json!({
                "auths": {
                    "own.example.org": {},
                    "a.example.org": {"auth": "YTpi"},
                    "b.example.org": {"identitytoken": "x"},
                    "c.example.org": {"email": "c@example.org"},
                    "d.example.org": {"unknown": [1]},
                },
                "credHelpers": {"own.example.org": "pass"},
            })
        );
    }

    #[test]
    fn a_keeper_that_is_elsewhere_too_stays_with_its_logins() {
        let text = r#"{"auths":{"ghcr.io":{}},"credsStore":"here"}"#;
        let docker = Docker::with(text);
        let folder = tempfile::tempdir().unwrap();
        let program = format!("{KEEPER}here{}", std::env::consts::EXE_SUFFIX);
        fs::write(folder.path().join(program), "").unwrap();
        leave_none_but_in(docker.0.path(), &[folder.path().to_owned()]).unwrap();
        assert_eq!(docker.text(), text);
    }

    #[cfg(unix)]
    #[test]
    fn the_daemon_sees_to_it_only_with_a_keeper_of_ours() {
        use std::os::unix::fs::symlink;

        let text = r#"{"auths":{"ghcr.io":{}}}"#;
        let docker = Docker::with(text);
        let data = tempfile::tempdir().unwrap();
        let after_login = || after_login(docker.0.path(), data.path()).unwrap();
        after_login();
        assert_eq!(docker.text(), text);

        let link = terminal::folder(data.path()).join(DETECTED);
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        // Somebody else's, and ours with the app gone.
        let theirs = data.path().join("theirs");
        fs::write(&theirs, "").unwrap();
        let ours = data.path().join("hideCore.app").join("hidecore");
        for target in [&theirs, &ours] {
            symlink(target, &link).unwrap();
            after_login();
            assert_eq!(docker.text(), text);
            fs::remove_file(&link).unwrap();
        }

        fs::create_dir_all(ours.parent().unwrap()).unwrap();
        fs::write(&ours, "").unwrap();
        symlink(&ours, &link).unwrap();
        after_login();
        assert_eq!(docker.text().trim(), "{}");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_stays_one_and_the_file_as_private_as_it_was() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let folder = tempfile::tempdir().unwrap();
        let real = folder.path().join("dotfiles.json");
        fs::write(&real, r#"{"auths":{"ghcr.io":{}}}"#).unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o640)).unwrap();
        let link = folder.path().join("config.json");
        symlink("dotfiles.json", &link).unwrap();
        have_docker_look(folder.path()).unwrap();
        assert_eq!(fs::read_link(&link).unwrap(), Path::new("dotfiles.json"));
        assert_eq!(fs::read_to_string(&real).unwrap().trim(), "{}");
        let mode = fs::metadata(&real).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);
    }
}
