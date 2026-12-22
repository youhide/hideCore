//! Getting the images that machines are made of, with a real Docker's
//! containerd and a real registry: Linux, root, `dockerd` and the internet.
#![cfg(target_os = "linux")]

use std::os::fd::AsFd;
use std::path::Path;

use hidecore_client::testing::Daemon;
use hidecore_core::machine::DISTROS;
use hidecore_guest::copy;
use hidecore_guest::images::Images;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a Docker engine and pulls an image"]
async fn an_image_becomes_a_folder_and_docker_does_not_see_it() {
    let daemon = Daemon::start(&[]);
    let images = Images::of(&daemon.places());
    // The second one limits less how much may be pulled.
    let ubuntu = &DISTROS[0];
    let reference = format!("{}:{}", ubuntu.repositories[1], ubuntu.releases[0]);
    let mut seen = 0;
    images
        .pull(&reference, |done, total| {
            assert!(done <= total, "{done} of {total}");
            seen = seen.max(done);
        })
        .await
        .unwrap();
    assert!(seen > 0, "no progress was told");
    assert!(
        images
            .digest(&reference)
            .await
            .unwrap()
            .starts_with("sha256:")
    );

    let place = tempfile::tempdir().unwrap();
    let root = place.path().join("root");
    let files = images.open(&reference).await.unwrap();
    copy::tree(files.root.as_fd(), &root, &|id| id, &|| false).unwrap();
    files.close().await;
    let release = std::fs::read_to_string(root.join("usr/lib/os-release")).unwrap();
    assert!(release.contains("VERSION_ID=\"26.04\""), "{release}");
    assert_eq!(
        std::fs::read_link(root.join("bin")).unwrap(),
        Path::new("usr/bin")
    );

    assert_eq!(daemon.docker(&["images", "--all", "--quiet"]), "");
    // Again, it is there: nothing comes.
    images.pull(&reference, |_, _| {}).await.unwrap();
    images.forget_old().await.unwrap();
    images.open(&reference).await.unwrap().close().await;

    let missing = images.pull("public.ecr.aws/docker/library/ubuntu:nothing", |_, _| {});
    assert!(missing.await.is_err());
}
