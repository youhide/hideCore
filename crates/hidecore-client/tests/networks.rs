//! Making networks and moving containers between them, on a real Docker engine:
//! `cargo test -p hidecore-client -- --ignored`, as root on Linux.
#![cfg(target_os = "linux")]

use hidecore_client::docker::Engine;
use hidecore_client::networks::{self, NewNetwork};
use hidecore_client::testing::Daemon;

#[test]
#[ignore = "starts a Docker engine"]
fn a_network_and_who_is_in_it() {
    let docker = Daemon::start(&[]);
    let engine = Engine::connect(&docker.socket()).unwrap();
    let inspect = |what: &str, format: &str| docker.docker(&["inspect", what, "--format", format]);

    let new = NewNetwork {
        name: "inside".into(),
        subnet: Some("10.99.0.0/24".into()),
        internal: true,
    };
    let id = networks::create(&engine, &new).unwrap();
    assert_eq!(inspect("inside", "{{.Id}}"), id);
    let made = "{{.Internal}} {{(index .IPAM.Config 0).Subnet}} {{.Driver}}";
    assert_eq!(inspect("inside", made), "true 10.99.0.0/24 bridge");

    // Docker's own words, for the user to read.
    let refused = |new: &NewNetwork| networks::create(&engine, new).unwrap_err().to_string();
    let again = refused(&new);
    assert!(again.contains("already exists"), "{again}");
    let wrong = NewNetwork {
        name: "wrong".into(),
        subnet: Some("10.99".into()),
        internal: false,
    };
    let wrong = refused(&wrong);
    assert!(wrong.contains("10.99"), "{wrong}");

    // Without a subnet, Docker chooses one.
    let open = NewNetwork {
        name: "open".into(),
        ..NewNetwork::default()
    };
    networks::create(&engine, &open).unwrap();
    assert!(inspect("open", made).starts_with("false 1"));

    docker.image("it", "");
    docker.docker(&["create", "--name", "web", "--network", "open", "it"]);
    let names = "{{range $name, $_ := .NetworkSettings.Networks}}{{$name}} {{end}}";
    networks::connect(&engine, &id, "web").unwrap();
    assert_eq!(inspect("web", names), "inside open");
    networks::disconnect(&engine, "open", "web").unwrap();
    assert_eq!(inspect("web", names), "inside");
}
