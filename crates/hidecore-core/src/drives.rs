//! Windows' paths and the engine's (ADR 0033, 5). The box has the folders of drive `C:`
//! below `/mnt/c`, where WSL's users look for them. The engine takes a bind apart at its
//! colons, and `C:\src:/src` has one too many: so what Docker's tools send is translated
//! before it gets there, and what the engine answers on its way back.
//!
//! Only what names a folder of this computer is touched, and all else stays as it came.

use serde_json::Value;

/// Where the box has the drives.
const DRIVES: &str = "/mnt";

/// The path in the box of one on this computer. `None` for any that is not on a drive.
pub fn into_box(path: &str) -> Option<String> {
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    let (drive, rest) = drive(path).or_else(|| git_bash(path))?;
    let rest = rest.replace('\\', "/");
    let rest = rest.trim_start_matches('/');
    let drive = drive.to_ascii_lowercase();
    Some(if rest.is_empty() {
        format!("{DRIVES}/{drive}")
    } else {
        format!("{DRIVES}/{drive}/{rest}")
    })
}

/// `C:\src` or `C:/src`. Not `C:src`, which is below whatever folder somebody is in.
fn drive(path: &str) -> Option<(char, &str)> {
    let mut letters = path.chars();
    let drive = letters.next().filter(char::is_ascii_alphabetic)?;
    let rest = letters.as_str().strip_prefix(':')?;
    rest.starts_with(['\\', '/']).then_some((drive, rest))
}

/// `/c/src` or `//c/src`, as Git's shell writes it, and Compose if it is told to.
fn git_bash(path: &str) -> Option<(char, &str)> {
    let path = path.strip_prefix("//").or_else(|| path.strip_prefix('/'))?;
    let mut letters = path.chars();
    let drive = letters.next().filter(char::is_ascii_alphabetic)?;
    let rest = letters.as_str();
    (rest.is_empty() || rest.starts_with('/')).then_some((drive, rest))
}

/// The path on this computer of one in the box. `None` for any that is not on a drive.
pub fn out_of_box(path: &str) -> Option<String> {
    let rest = path.strip_prefix(DRIVES)?.strip_prefix('/')?;
    let mut letters = rest.chars();
    let drive = letters.next().filter(char::is_ascii_lowercase)?;
    let rest = letters.as_str();
    let rest = match rest.strip_prefix('/') {
        Some(rest) => rest,
        None if rest.is_empty() => "",
        None => return None,
    };
    let drive = drive.to_ascii_uppercase();
    Some(format!(r"{drive}:\{}", rest.replace('/', r"\")))
}

/// What a request or an answer of Docker's API may have in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holds {
    /// One, as to make it or as it is.
    Container,
    Containers,
    Volume,
    Volumes,
}

/// What a request's own body has to be translated for, by its method and path.
pub fn asks(method: &str, path: &str) -> Option<Holds> {
    match (method, &*parts(path)) {
        ("POST", ["containers", "create"]) => Some(Holds::Container),
        ("POST", ["volumes", "create"]) => Some(Holds::Volume),
        _ => None,
    }
}

/// What the answer to a request has to be translated for.
pub fn answers(method: &str, path: &str) -> Option<Holds> {
    match (method, &*parts(path)) {
        ("GET", ["containers", "json"]) => Some(Holds::Containers),
        ("GET", ["containers", _, "json"]) => Some(Holds::Container),
        ("GET", ["volumes"]) => Some(Holds::Volumes),
        ("GET", ["volumes", _]) | ("POST", ["volumes", "create"]) => Some(Holds::Volume),
        _ => None,
    }
}

/// The parts of a path without the version before it, such as `/v1.52`.
fn parts(path: &str) -> Vec<&str> {
    let path = path.split('?').next().unwrap_or_default();
    let mut parts: Vec<_> = path.split('/').filter(|part| !part.is_empty()).collect();
    let is_version = |part: &&str| {
        part.strip_prefix('v')
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
    };
    if parts.first().is_some_and(is_version) {
        parts.remove(0);
    }
    parts
}

/// The folders and files that a container to be made is to have, by their paths for the
/// engine. Of one that it does not find it makes an empty folder, or says that there is
/// none, by how it was asked for.
pub fn bound(body: &Value) -> Vec<&str> {
    let list = |name: &str| body["HostConfig"][name].as_array().into_iter().flatten();
    let binds = list("Binds").filter_map(Value::as_str);
    let binds = binds.filter_map(|bind| bind.split(':').next());
    let mounts = list("Mounts").filter(|mount| mount["Type"] == "bind");
    let mounts = mounts.filter_map(|mount| mount["Source"].as_str());
    // The others are names of volumes.
    binds
        .chain(mounts)
        .filter(|path| path.starts_with('/'))
        .collect()
}

/// Translates the body of a request. `false` if nothing in it had to be.
pub fn translate_request(body: &mut Value, holds: Holds) -> bool {
    each(body, holds, &into_box, &|bind| {
        // Where the source ends: at the first colon that is not the drive's.
        let long = if bind.starts_with(r"\\?\") { 4 } else { 0 };
        let drive = if drive(&bind[long..]).is_some() { 2 } else { 0 };
        let end = bind[long + drive..].find(':')? + long + drive;
        Some(into_box(&bind[..end])? + &bind[end..])
    })
}

/// Asks for the folders in the body of a request by other names, all of them paths in the
/// box. `name` has none for one that is to stay. `false` if all did.
pub fn rename(body: &mut Value, holds: Holds, name: &dyn Fn(&str) -> Option<String>) -> bool {
    each(body, holds, name, &|bind| {
        let end = bind.find(':')?;
        Some(name(&bind[..end])? + &bind[end..])
    })
}

/// Translates the body of an answer. `false` if nothing in it had to be.
pub fn translate_answer(body: &mut Value, holds: Holds) -> bool {
    each(body, holds, &out_of_box, &|bind| {
        let end = bind.find(':')?;
        Some(out_of_box(&bind[..end])? + &bind[end..])
    })
}

type Translate<'a> = &'a dyn Fn(&str) -> Option<String>;

fn each(body: &mut Value, holds: Holds, path: Translate, bind: Translate) -> bool {
    match holds {
        Holds::Container => container(body, path, bind),
        Holds::Containers => all(Some(body), |body| container(body, path, bind)),
        Holds::Volume => volume(body, path),
        Holds::Volumes => all(body.get_mut("Volumes"), |body| volume(body, path)),
    }
}

/// Does it with every one in a list, and says whether any changed.
fn all(list: Option<&mut Value>, mut change: impl FnMut(&mut Value) -> bool) -> bool {
    let list = list.and_then(Value::as_array_mut).into_iter().flatten();
    list.fold(false, |changed, one| change(one) | changed)
}

fn container(body: &mut Value, path: Translate, bind: Translate) -> bool {
    // As a container is made, and as it is.
    let mut changed = all(body.get_mut("Mounts"), |mount| source(mount, path));
    if let Some(host) = body.get_mut("HostConfig") {
        changed |= all(host.get_mut("Binds"), |one| text(Some(one), bind));
        changed |= all(host.get_mut("Mounts"), |mount| source(mount, path));
    }
    changed
}

fn source(mount: &mut Value, path: Translate) -> bool {
    mount["Type"] == "bind" && text(mount.get_mut("Source"), path)
}

/// A volume that is a folder: of the driver `local`, and bound.
fn volume(body: &mut Value, path: Translate) -> bool {
    ["DriverOpts", "Options"].into_iter().any(|options| {
        let Some(options) = body.get_mut(options).filter(|options| options.is_object()) else {
            return false;
        };
        let mut how = options["o"].as_str().unwrap_or_default().split(',');
        how.any(|how| matches!(how, "bind" | "rbind")) && text(options.get_mut("device"), path)
    })
}

fn text(value: Option<&mut Value>, translate: Translate) -> bool {
    let Some(value) = value else { return false };
    match value.as_str().and_then(translate) {
        Some(translated) => {
            *value = translated.into();
            true
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn there_and_back() {
        for (here, inside) in [
            (r"C:\Users\ana\shop", "/mnt/c/Users/ana/shop"),
            (r"D:\", "/mnt/d"),
            (r"C:\a b\ção", "/mnt/c/a b/ção"),
        ] {
            assert_eq!(into_box(here).as_deref(), Some(inside));
            assert_eq!(out_of_box(inside).as_deref(), Some(here));
        }
        for other in [
            "c:/Users/ana",
            r"\\?\C:\Users\ana",
            "/c/Users/ana",
            "//c/Users/ana",
            r"c:\Users/ana",
        ] {
            let inside = into_box(other);
            assert_eq!(inside.as_deref(), Some("/mnt/c/Users/ana"), "{other}");
        }
    }

    #[test]
    fn what_is_on_no_drive() {
        for path in [
            "",
            "data",
            "c:",
            "C:src",
            "/",
            "/var/run/docker.sock",
            "/mnt/c/src",
            "/cc/src",
            "./src",
            r"\\server\share",
            "ç:/src",
        ] {
            assert_eq!(into_box(path), None, "{path}");
        }
        for path in [
            "",
            "/mnt",
            "/mnt/",
            "/mnt/data",
            "/mnt/C",
            "/home/c",
            "/mnt/ç",
        ] {
            assert_eq!(out_of_box(path), None, "{path}");
        }
    }

    #[test]
    fn which_requests() {
        assert_eq!(
            asks("POST", "/v1.52/containers/create?name=web"),
            Some(Holds::Container)
        );
        assert_eq!(asks("POST", "/volumes/create"), Some(Holds::Volume));
        assert_eq!(asks("GET", "/containers/create"), None);
        assert_eq!(asks("POST", "/v1.52/containers/create/start"), None);
        assert_eq!(
            answers("GET", "/v1.52/containers/json?all=1"),
            Some(Holds::Containers)
        );
        assert_eq!(
            answers("GET", "/containers/web/json"),
            Some(Holds::Container)
        );
        assert_eq!(answers("GET", "/containers/web/logs"), None);
        assert_eq!(answers("GET", "/v1.52/volumes"), Some(Holds::Volumes));
        assert_eq!(answers("GET", "/volumes/data"), Some(Holds::Volume));
        assert_eq!(answers("DELETE", "/volumes/data"), None);
        assert_eq!(answers("GET", ""), None);
    }

    #[test]
    fn the_folders_that_a_container_is_to_have() {
        let body = json!({ "HostConfig": {
            "Binds": ["/srv/code:/app:ro", "data:/data", "/one"],
            "Mounts": [
                { "Type": "bind", "Source": "/srv/more", "Target": "/x" },
                { "Type": "volume", "Source": "/odd", "Target": "/y" },
            ],
        }});
        assert_eq!(bound(&body), ["/srv/code", "/one", "/srv/more"]);
        for odd in [
            json!({}),
            json!([]),
            json!({ "HostConfig": { "Binds": null } }),
        ] {
            assert!(bound(&odd).is_empty());
        }
    }

    #[test]
    fn a_container_to_make() {
        let mut body = json!({
            "Image": r"C:\not\a\path",
            "Volumes": { "/data": {} },
            "Labels": { "com.docker.compose.project.working_dir": r"C:\shop" },
            "HostConfig": {
                "Binds": [
                    r"C:\shop:/app",
                    "d:/shop/data:/data:ro",
                    r"\\?\C:\shop:/long",
                    "/c/shop:/bash:rw,z",
                    "data:/var/lib/data",
                    "/var/run/docker.sock:/var/run/docker.sock",
                    "c:/data",
                ],
                "Mounts": [
                    { "Type": "bind", "Source": r"C:\shop", "Target": "/app" },
                    { "Type": "volume", "Source": "data", "Target": "/data" },
                    { "Type": "tmpfs", "Target": "/tmp" },
                ],
                "NanoCpus": 1_500_000_000_u64,
            },
        });
        let mut expected = body.clone();
        expected["HostConfig"]["Binds"] = json!([
            "/mnt/c/shop:/app",
            "/mnt/d/shop/data:/data:ro",
            "/mnt/c/shop:/long",
            "/mnt/c/shop:/bash:rw,z",
            "data:/var/lib/data",
            "/var/run/docker.sock:/var/run/docker.sock",
            "c:/data",
        ]);
        expected["HostConfig"]["Mounts"][0]["Source"] = "/mnt/c/shop".into();
        assert!(translate_request(&mut body, Holds::Container));
        assert_eq!(body, expected);
        // It has nothing more to translate.
        assert!(!translate_request(&mut body, Holds::Container));
        assert_eq!(body, expected);
    }

    #[test]
    fn folders_by_other_names() {
        let name = |path: &str| {
            let rest = path.strip_prefix("/mnt/c/SHOP")?;
            Some(format!("/mnt/c/shop{rest}"))
        };
        let mut body = json!({ "HostConfig": {
            "Binds": ["/mnt/c/SHOP/src:/mnt/c/SHOP:ro", "/mnt/c/shop:/app", "data:/data"],
            "Mounts": [{ "Type": "bind", "Source": "/mnt/c/SHOP", "Target": "/x" }],
        }});
        assert!(rename(&mut body, Holds::Container, &name));
        let binds = json!([
            "/mnt/c/shop/src:/mnt/c/SHOP:ro",
            "/mnt/c/shop:/app",
            "data:/data"
        ]);
        assert_eq!(body["HostConfig"]["Binds"], binds);
        assert_eq!(body["HostConfig"]["Mounts"][0]["Source"], "/mnt/c/shop");
        assert!(!rename(&mut body, Holds::Container, &name));

        let options = json!({ "o": "bind", "device": "/mnt/c/SHOP" });
        let mut body = json!({ "Name": "code", "DriverOpts": options });
        assert!(rename(&mut body, Holds::Volume, &name));
        assert_eq!(body["DriverOpts"]["device"], "/mnt/c/shop");
    }

    #[test]
    fn containers_as_they_are() {
        let mut body = json!([
            { "Id": "a", "Mounts": [
                { "Type": "bind", "Source": "/mnt/c/shop", "Destination": "/mnt/c/shop" },
                { "Type": "volume", "Name": "data", "Source": "/mnt/c/volume" },
            ]},
            { "Id": "b", "Mounts": [] },
        ]);
        let mut expected = body.clone();
        expected[0]["Mounts"][0]["Source"] = r"C:\shop".into();
        assert!(translate_answer(&mut body, Holds::Containers));
        assert_eq!(body, expected);

        let mut body = json!({
            "HostConfig": { "Binds": ["/mnt/c/shop:/app:ro", "data:/data"], "Mounts": null },
            "Mounts": [{ "Type": "bind", "Source": "/mnt/c/shop" }],
        });
        assert!(translate_answer(&mut body, Holds::Container));
        assert_eq!(body["HostConfig"]["Binds"][0], r"C:\shop:/app:ro");
        assert_eq!(body["HostConfig"]["Binds"][1], "data:/data");
        assert_eq!(body["Mounts"][0]["Source"], r"C:\shop");
    }

    #[test]
    fn volumes_that_are_folders() {
        let device = |how: &str| {
            json!({ "Name": "code", "Driver": "local",
                "DriverOpts": { "type": "none", "o": how, "device": r"C:\shop" } })
        };
        let mut body = device("ro,bind");
        assert!(translate_request(&mut body, Holds::Volume));
        assert_eq!(body["DriverOpts"]["device"], "/mnt/c/shop");
        // Something else than a folder, such as NFS.
        assert!(!translate_request(
            &mut device("addr=10.0.0.1"),
            Holds::Volume
        ));

        let mut body = json!({ "Volumes": [
            { "Name": "data", "Options": null },
            { "Name": "code", "Options": { "o": "bind", "device": "/mnt/c/shop" } },
        ], "Warnings": null });
        assert!(translate_answer(&mut body, Holds::Volumes));
        assert_eq!(body["Volumes"][1]["Options"]["device"], r"C:\shop");
        assert_eq!(body["Volumes"][0]["Options"], Value::Null);
    }

    #[test]
    fn whatever_else_there_is() {
        for holds in [
            Holds::Container,
            Holds::Containers,
            Holds::Volume,
            Holds::Volumes,
        ] {
            for body in [
                json!(null),
                json!("C:\\"),
                json!([1, null]),
                json!({ "HostConfig": [], "Mounts": {}, "DriverOpts": "o", "Volumes": 3 }),
                json!({ "HostConfig": { "Binds": [null, 1, ":", r"\\?\"], "Mounts": [[]] } }),
            ] {
                let mut now = body.clone();
                assert!(!translate_request(&mut now, holds));
                assert!(!translate_answer(&mut now, holds));
                assert_eq!(now, body);
            }
        }
    }
}
