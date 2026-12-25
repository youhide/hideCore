//! PostgreSQL's data in a folder on a Windows drive. Such a folder keeps no Linux owners, and
//! PostgreSQL wants one of its own: the container starts and ends, with an error that does not
//! say what to do (ADR 0047). So the answer to who makes the container has a line about it
//! among its `Warnings`, which Docker's tools print.
//!
//! It is only a help: an answer that is not as expected goes on as it came.

use hidecore_core::drives;
use serde_json::Value;

/// Where PostgreSQL's images have the data, up to 17. Later ones have it elsewhere in
/// [`FOLDER`], so whoever has that folder has the data of all.
const DATA: &str = "/var/lib/postgresql/data";
const FOLDER: &str = "/var/lib/postgresql";

/// What to say of a container that is to be made, whose folders have their paths for the
/// engine. `fast` are the fast folders, which are on Linux' side.
pub fn warning(request: &Value, fast: &[String]) -> Option<String> {
    let environment = request["Env"].as_array().into_iter().flatten();
    let mut set = environment.filter_map(|one| one.as_str()?.strip_prefix("PGDATA="));
    let set = set.next_back().filter(|place| place.starts_with('/'));
    let data = parts(set.unwrap_or(DATA));
    // The innermost has it: a volume in the folder keeps the data out of it.
    let (target, source) = mounts(request)
        .into_iter()
        .filter(|(target, _)| data.starts_with(&parts(target)))
        .max_by_key(|(target, _)| parts(target).len())?;
    // Any other image may have something of its own in a folder above.
    if set.is_none() && !parts(target).starts_with(&parts(FOLDER)) {
        return None;
    }
    let source = source?;
    let here = drives::out_of_box(source)?;
    let below = &data[parts(target).len()..];
    let place = [&parts(source), below].concat();
    if fast.iter().any(|fast| is_in(&place, &parts(fast))) {
        return None;
    }
    Some(format!(
        "PostgreSQL cannot keep its data in {here}, as a folder on a Windows drive has no Linux \
         owners: use a volume instead, such as pgdata:{target}"
    ))
}

/// Adds a warning to the engine's answer. `false` if that is none of a container it made.
pub fn add(answer: &mut Value, warning: &str) -> bool {
    if !answer["Id"].is_string() {
        return false;
    }
    match answer.get_mut("Warnings") {
        Some(Value::Array(warnings)) => warnings.push(warning.into()),
        Some(none @ Value::Null) => *none = Value::Array(vec![warning.into()]),
        _ => return false,
    }
    true
}

/// What is mounted in the container: where, and the folder that it is, if it is one.
fn mounts(request: &Value) -> Vec<(&str, Option<&str>)> {
    let host = &request["HostConfig"];
    let list = |name: &str| host[name].as_array().into_iter().flatten();
    let binds = list("Binds").filter_map(|bind| {
        let mut parts = bind.as_str()?.split(':');
        let (source, target) = (parts.next()?, parts.next()?);
        // Any other is the name of a volume.
        Some((target, source.starts_with('/').then_some(source)))
    });
    let mounts = list("Mounts").filter_map(|mount| {
        let source = (mount["Type"] == "bind").then(|| mount["Source"].as_str());
        Some((mount["Target"].as_str()?, source.flatten()))
    });
    let others = [&request["Volumes"], &host["Tmpfs"]].into_iter();
    let others = others.filter_map(Value::as_object).flatten();
    let others = others.map(|(target, _)| (target.as_str(), None));
    binds.chain(mounts).chain(others).collect()
}

fn parts(path: &str) -> Vec<&str> {
    path.split('/')
        .filter(|part| !matches!(*part, "" | "."))
        .collect()
}

/// Whether a path is `folder` or in it, for Windows, which does not tell capitals.
fn is_in(path: &[&str], folder: &[&str]) -> bool {
    path.len() >= folder.len()
        && path
            .iter()
            .zip(folder)
            .all(|(one, other)| one.to_lowercase() == other.to_lowercase())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn of(host: Value) -> Option<String> {
        warning(&json!({ "Image": "postgres:18", "HostConfig": host }), &[])
    }

    fn bound(binds: &[&str]) -> Option<String> {
        of(json!({ "Binds": binds }))
    }

    #[test]
    fn a_folder_of_windows_for_the_data() {
        let why = bound(&["/mnt/c/shop/data:/var/lib/postgresql"]).unwrap();
        assert_eq!(
            why,
            "PostgreSQL cannot keep its data in C:\\shop\\data, as a folder on a Windows drive \
             has no Linux owners: use a volume instead, such as pgdata:/var/lib/postgresql"
        );
        let why = bound(&["/mnt/c/shop/data:/var/lib/postgresql/data/:rw"]).unwrap();
        assert!(why.ends_with("pgdata:/var/lib/postgresql/data/"), "{why}");
        let mount =
            json!({ "Type": "bind", "Source": "/mnt/d/data", "Target": "/var/lib/postgresql" });
        let why = of(json!({ "Binds": null, "Mounts": [mount] })).unwrap();
        assert!(why.contains(r" in D:\data, "), "{why}");
    }

    #[test]
    fn what_postgresql_does_not_mind() {
        for binds in [
            &["pgdata:/var/lib/postgresql"][..],
            &["/mnt/c/shop:/app", "pgdata:/var/lib/postgresql/data"],
            &["/mnt/c/shop/init:/docker-entrypoint-initdb.d:ro"],
            &["/mnt/c/shop/hba.conf:/var/lib/postgresql/pg_hba.conf"],
            &["/mnt/c/shop:/var/lib/postgresql-backup"],
            &["/mnt/c/shop:/var/lib"],
            // Of the engine's own, where owners hold.
            &["/srv/data:/var/lib/postgresql"],
            // The data is in the volume, and the folder has the rest.
            &[
                "/mnt/c/shop:/var/lib/postgresql",
                "pgdata:/var/lib/postgresql/data",
            ],
            &["/mnt/c/shop"],
            &[],
        ] {
            assert_eq!(bound(binds), None, "{binds:?}");
        }
        let bind = "/mnt/c/shop:/var/lib/postgresql";
        let data = json!({ "/var/lib/postgresql/data": {} });
        let request = json!({ "Volumes": data, "HostConfig": { "Binds": [bind] } });
        assert_eq!(warning(&request, &[]), None);
        assert_eq!(of(json!({ "Binds": [bind], "Tmpfs": data })), None);
        for odd in [
            json!([]),
            json!({ "Env": 1, "HostConfig": { "Binds": [1], "Mounts": [{}] } }),
        ] {
            assert_eq!(warning(&odd, &[]), None);
        }
    }

    #[test]
    fn where_the_request_has_the_data() {
        let of = |place: &str, bind: &str| {
            let env = [format!("PGDATA={place}"), "POSTGRES_PASSWORD=x".to_owned()];
            warning(
                &json!({ "Env": env, "HostConfig": { "Binds": [bind] } }),
                &[],
            )
        };
        for bind in ["/mnt/c/shop:/pg", "/mnt/c/shop:/pg/data"] {
            assert!(of("/pg/data", bind).is_some(), "{bind}");
        }
        assert!(
            of(
                "/var/lib/postgresql/data/pgdata",
                "/mnt/c/a:/var/lib/postgresql/data"
            )
            .is_some()
        );
        assert_eq!(of("/pg/data", "/mnt/c/shop:/var/lib/postgresql/data"), None);
        assert_eq!(of("/pg/data", "/mnt/c/shop:/pg/other"), None);
        // As the images take an empty one.
        assert!(of("", "/mnt/c/shop:/var/lib/postgresql").is_some());
    }

    #[test]
    fn a_fast_folder_keeps_owners() {
        let of = |bind: &str, fast: &str| {
            let request = json!({ "HostConfig": { "Binds": [bind] } });
            warning(&request, &[fast.to_owned()]).is_none()
        };
        let bind = "/mnt/c/shop/data:/var/lib/postgresql";
        assert!(of(bind, "/mnt/c/Shop/data"));
        assert!(of(bind, "/mnt/c/shop/data/data"));
        assert!(of(bind, "/mnt/c/shop"));
        assert!(!of(bind, "/mnt/c/shop/dat"));
        assert!(!of(bind, "/mnt/c/shop/data/other"));
    }

    #[test]
    fn the_answers_that_it_is_added_to() {
        for (before, after) in [
            (json!(null), json!(["new"])),
            (json!([]), json!(["new"])),
            (json!(["old"]), json!(["old", "new"])),
        ] {
            let mut answer = json!({ "Id": "a", "Warnings": before });
            assert!(add(&mut answer, "new"));
            assert_eq!(answer, json!({ "Id": "a", "Warnings": after }));
        }
        for odd in [
            json!({ "Id": "a" }),
            json!({ "Id": "a", "Warnings": "one" }),
            json!({ "Id": 1, "Warnings": [] }),
            json!({ "message": "no" }),
            json!(["a"]),
            json!("a"),
            json!(null),
        ] {
            let mut answer = odd.clone();
            assert!(!add(&mut answer, "new"), "{odd}");
            assert_eq!(answer, odd);
        }
    }
}
