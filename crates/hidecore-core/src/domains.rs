//! Which container a name under [`SUFFIX`] leads to, and which of its ports
//! (ADR 0021). The daemon routes by this and the app shows addresses by it.

use serde::{Deserialize, Serialize};

/// What every name ends in. The system answers all of them with the loopback.
pub const SUFFIX: &str = "hidecore.localhost";

/// The label that says which port has a container's pages, or `none`.
pub const PORT_LABEL: &str = "hidecore.http.port";

/// TCP ports that never have pages to show, however they are exposed: remote
/// shells, mail, TLS, databases, queues, caches.
const NOT_WEB: [u16; 26] = [
    22, 25, 53, 110, 143, 443, 465, 587, 993, 995, 1025, 1433, 1521, 1883, 2181, 3306, 4222, 5432,
    5671, 5672, 6379, 8443, 9042, 9092, 11211, 27017,
];

/// A container, as far as its names go.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Site {
    pub id: String,
    pub name: String,
    /// Its Compose project and service.
    pub project: Option<String>,
    pub service: Option<String>,
    /// Seconds since the Unix epoch.
    pub created: i64,
    /// The TCP ports it exposes or publishes, by their numbers inside it.
    pub ports: Vec<u16>,
    /// The value of [`PORT_LABEL`].
    pub label: Option<String>,
    /// Whether Docker starts it again by itself when the engine starts.
    pub returns: bool,
}

/// Where its pages are.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Pages {
    At(u16),
    /// One of these, and no way to tell.
    OneOf(Vec<u16>),
    Unknown,
    /// It is to have no name.
    Hidden,
}

impl Site {
    fn labelled(&self) -> Option<u16> {
        self.label.as_ref()?.trim().parse().ok()
    }

    /// The ports that may have pages.
    fn web_ports(&self) -> Vec<u16> {
        let mut ports: Vec<_> = self
            .ports
            .iter()
            .copied()
            .filter(|port| !NOT_WEB.contains(port))
            .collect();
        ports.sort_unstable();
        ports.dedup();
        ports
    }

    fn pages(&self) -> Pages {
        if self.label.as_deref().map(str::trim) == Some("none") {
            return Pages::Hidden;
        }
        if let Some(port) = self.labelled() {
            return Pages::At(port);
        }
        let ports = self.web_ports();
        match ports[..] {
            [] => Pages::Unknown,
            [port] => Pages::At(port),
            _ if ports.contains(&80) => Pages::At(80),
            _ if ports.contains(&8080) => Pages::At(8080),
            _ => Pages::OneOf(ports),
        }
    }

    /// Its name without the suffix: under its project, if it is in one.
    fn own_name(&self) -> String {
        match (&self.project, &self.service) {
            (Some(project), Some(service)) => format!("{}.{}", label(service), label(project)),
            _ => label(&self.name),
        }
    }

    fn is(&self, project: &str, service: &str) -> bool {
        let same = |mine: &Option<String>, asked| mine.as_deref().map(label) == Some(asked);
        same(&self.project, project.to_owned()) && same(&self.service, service.to_owned())
    }
}

/// Where a request goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    To {
        id: String,
        port: u16,
    },
    /// Several could be meant: their names, without the suffix.
    Choose(Vec<String>),
    /// The container called this says nothing of a port with pages.
    NoPort(String),
    /// The suffix alone.
    Index,
    /// Nothing that runs has this name.
    Nobody,
}

/// As a part of a host name: Docker allows more than those do.
fn label(name: &str) -> String {
    name.to_ascii_lowercase().replace(['_', '.'], "-")
}

/// The part of a request's `Host` before the suffix, empty for the suffix
/// alone. `None` when it is not under it.
pub fn name_in(host: &str) -> Option<String> {
    let host = match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|byte| byte.is_ascii_digit()) => name,
        _ => host,
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let name = host.strip_suffix(SUFFIX)?;
    if name.is_empty() {
        return Some(String::new());
    }
    Some(name.strip_suffix('.')?.replace('_', "-"))
}

/// Where the name `name`, without the suffix, leads among the containers that
/// run.
pub fn route(sites: &[Site], name: &str) -> Route {
    if name.is_empty() {
        return Route::Index;
    }
    let mut sites: Vec<_> = sites
        .iter()
        .filter(|site| site.pages() != Pages::Hidden)
        .collect();
    // The oldest first: a name does not move when another container starts.
    sites.sort_by(|one, other| (one.created, &one.name).cmp(&(other.created, &other.name)));
    let parts: Vec<_> = name.split('.').collect();
    if let Some(found) = find(&sites, &parts) {
        return found;
    }
    // A port in front of a container's name.
    if let [port, rest @ ..] = &parts[..]
        && let Ok(port) = port.parse::<u16>()
        && let Some(site) = one(&sites, rest)
        && site.web_ports().contains(&port)
    {
        return Route::To {
            id: site.id.clone(),
            port,
        };
    }
    Route::Nobody
}

fn find(sites: &[&Site], parts: &[&str]) -> Option<Route> {
    if let [project] = parts {
        let services = services(sites, project);
        if !services.is_empty() {
            return Some(project_route(&services));
        }
    }
    one(sites, parts).map(site_route)
}

/// The container that `parts` names: a service in a project, or one by its
/// own name.
fn one<'a>(sites: &[&'a Site], parts: &[&str]) -> Option<&'a Site> {
    match parts {
        [service, project] => sites.iter().find(|site| site.is(project, service)),
        [name] => sites.iter().find(|site| label(&site.name) == *name),
        _ => None,
    }
    .copied()
}

/// The first container of each service of a project.
fn services<'a>(sites: &[&'a Site], project: &str) -> Vec<&'a Site> {
    let mut services: Vec<&Site> = Vec::new();
    for site in sites {
        let mine = site.project.as_deref().map(label).as_deref() == Some(project);
        let known = services.iter().any(|other| other.service == site.service);
        if mine && site.service.is_some() && !known {
            services.push(site);
        }
    }
    services
}

fn site_route(site: &Site) -> Route {
    match site.pages() {
        Pages::At(port) => Route::To {
            id: site.id.clone(),
            port,
        },
        Pages::OneOf(ports) => {
            let name = site.own_name();
            Route::Choose(ports.iter().map(|port| format!("{port}.{name}")).collect())
        }
        Pages::Unknown | Pages::Hidden => Route::NoPort(site.own_name()),
    }
}

/// A project's own name: its only service with the label, or else its only
/// one with pages.
fn project_route(services: &[&Site]) -> Route {
    let labelled: Vec<_> = services
        .iter()
        .filter(|site| site.labelled().is_some())
        .collect();
    if let [site] = labelled[..] {
        return site_route(site);
    }
    let with_pages: Vec<_> = services
        .iter()
        .filter(|site| site.pages() != Pages::Unknown)
        .collect();
    match with_pages[..] {
        [] => Route::NoPort(
            services[0]
                .project
                .as_deref()
                .map(label)
                .unwrap_or_default(),
        ),
        [site] => site_route(site),
        _ => {
            let mut names: Vec<_> = with_pages.iter().map(|site| site.own_name()).collect();
            names.sort();
            Route::Choose(names)
        }
    }
}

/// The names that lead to pages, without the suffix, in order: what the page
/// of the suffix lists.
pub fn names(sites: &[Site]) -> Vec<String> {
    let mut names: Vec<_> = sites
        .iter()
        .flat_map(|site| [site.project.as_deref().map(label), Some(site.own_name())])
        .flatten()
        .filter(|name| matches!(route(sites, name), Route::To { .. } | Route::Choose(_)))
        .collect();
    names.sort_by(|one, other| {
        // A project before its services.
        let key = |name: &str| {
            let mut parts: Vec<_> = name.split('.').map(str::to_owned).collect();
            parts.reverse();
            parts
        };
        key(one).cmp(&key(other))
    });
    names.dedup();
    names
}

/// The name that leads to the container `id`, without the suffix. `None` when
/// it has no pages, or another has its name.
pub fn name_of(sites: &[Site], id: &str) -> Option<String> {
    let site = sites.iter().find(|site| site.id == id)?;
    // A replica that is not the first has its container's name only.
    [site.own_name(), label(&site.name)]
        .into_iter()
        .find(|name| match route(sites, name) {
            Route::To { id: found, .. } => found == id,
            Route::Choose(names) => names.iter().any(
                |port| matches!(route(sites, port), Route::To { id: found, .. } if found == id),
            ),
            _ => false,
        })
}

/// A project's own name, without the suffix. `None` when nothing in it has
/// pages.
pub fn project_name(sites: &[Site], project: &str) -> Option<String> {
    let name = label(project);
    let known = sites
        .iter()
        .any(|site| site.project.as_deref() == Some(project));
    let leads = matches!(route(sites, &name), Route::To { .. } | Route::Choose(_));
    (known && leads).then_some(name)
}

/// The address of a name, for a daemon that listens on `port`.
pub fn address(name: &str, port: u16) -> String {
    let dot = if name.is_empty() { "" } else { "." };
    match port {
        80 => format!("http://{name}{dot}{SUFFIX}"),
        port => format!("http://{name}{dot}{SUFFIX}:{port}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(name: &str, ports: &[u16]) -> Site {
        Site {
            id: format!("id-{name}"),
            name: name.into(),
            ports: ports.into(),
            ..Site::default()
        }
    }

    fn service(project: &str, service: &str, ports: &[u16]) -> Site {
        Site {
            project: Some(project.into()),
            service: Some(service.into()),
            ..site(&format!("{project}-{service}-1"), ports)
        }
    }

    fn to(name: &str, port: u16) -> Route {
        Route::To {
            id: format!("id-{name}"),
            port,
        }
    }

    #[test]
    fn hosts_under_the_suffix() {
        let name = |host| name_in(host);
        assert_eq!(name("shop.hidecore.localhost").as_deref(), Some("shop"));
        assert_eq!(
            name("API.My_Shop.HideCore.localhost.:7080").as_deref(),
            Some("api.my-shop")
        );
        assert_eq!(name("hidecore.localhost").as_deref(), Some(""));
        for other in [
            "localhost",
            "nothidecore.localhost",
            "app.localhost:80",
            "[::1]:80",
            "",
        ] {
            assert_eq!(name(other), None, "{other}");
        }
    }

    #[test]
    fn two_projects_with_the_same_service() {
        let sites = [
            service("shop", "web", &[3000]),
            service("shop", "db", &[5432]),
            service("blog", "web", &[80, 443]),
        ];
        assert_eq!(route(&sites, "web.shop"), to("shop-web-1", 3000));
        assert_eq!(route(&sites, "web.blog"), to("blog-web-1", 80));
        // The database has no pages, so the project's are the other's.
        assert_eq!(route(&sites, "shop"), to("shop-web-1", 3000));
        assert_eq!(route(&sites, "db.shop"), Route::NoPort("db.shop".into()));
        // Nothing is just `web`.
        assert_eq!(route(&sites, "web"), Route::Nobody);
        assert_eq!(route(&sites, "shop-web-1"), to("shop-web-1", 3000));
        assert_eq!(project_name(&sites, "shop").as_deref(), Some("shop"));
        assert_eq!(project_name(&sites, "web"), None);
        assert_eq!(names(&sites), ["blog", "web.blog", "shop", "web.shop"]);
    }

    #[test]
    fn a_port_is_never_guessed() {
        let mut sites = vec![site("minio", &[9000, 9001]), site("node", &[])];
        let both = Route::Choose(vec!["9000.minio".into(), "9001.minio".into()]);
        assert_eq!(route(&sites, "minio"), both);
        assert_eq!(route(&sites, "9001.minio"), to("minio", 9001));
        assert_eq!(route(&sites, "9002.minio"), Route::Nobody);
        assert_eq!(route(&sites, "node"), Route::NoPort("node".into()));
        assert_eq!(name_of(&sites, "id-minio").as_deref(), Some("minio"));
        assert_eq!(name_of(&sites, "id-node"), None);

        sites[0].label = Some("9001".into());
        assert_eq!(route(&sites, "minio"), to("minio", 9001));
        sites[0].label = Some("none".into());
        assert_eq!(route(&sites, "minio"), Route::Nobody);
        assert_eq!(route(&sites, "9001.minio"), Route::Nobody);
        assert_eq!(names(&sites), Vec::<String>::new());
    }

    #[test]
    fn a_project_with_several_services() {
        let mut sites = [
            service("shop", "web", &[3000]),
            service("shop", "api", &[8080, 9090]),
        ];
        let both = Route::Choose(vec!["api.shop".into(), "web.shop".into()]);
        assert_eq!(route(&sites, "shop"), both);
        assert_eq!(route(&sites, "api.shop"), to("shop-api-1", 8080));
        sites[0].label = Some("3000".into());
        assert_eq!(route(&sites, "shop"), to("shop-web-1", 3000));
    }

    #[test]
    fn who_has_a_name() {
        let old = Site {
            created: 1,
            ..site("my.app", &[80])
        };
        let new = Site {
            created: 2,
            ..site("my_app", &[80])
        };
        let sites = [new, old];
        assert_eq!(route(&sites, "my-app"), to("my.app", 80));
        assert_eq!(name_of(&sites, "id-my_app"), None);

        // A project before a container, and the first replica of a service.
        let mut second = service("shop", "web", &[80]);
        (second.created, second.id) = (5, "id-second".into());
        second.name = "shop-web-2".into();
        let sites = [second, service("shop", "web", &[80]), site("shop", &[80])];
        assert_eq!(route(&sites, "shop"), to("shop-web-1", 80));
        assert_eq!(name_of(&sites, "id-second").as_deref(), Some("shop-web-2"));
        assert_eq!(name_of(&sites, "id-shop"), None);
    }

    #[test]
    fn addresses() {
        assert_eq!(
            address("web.shop", 80),
            "http://web.shop.hidecore.localhost"
        );
        assert_eq!(address("", 7080), "http://hidecore.localhost:7080");
    }
}
