use super::*;

#[test]
fn project_images_are_version_locked() {
    assert_eq!(
        app_image(),
        format!(
            "ghcr.io/zcashlabs/thus-spoke-zakura-app:{}",
            env!("CARGO_PKG_VERSION")
        )
    );
    assert_eq!(
        ZTREAMER_IMAGE,
        "ghcr.io/zcashlabs/ztreamer:sha-1213606@sha256:ad249e695d765d0253d79fc3141435b2021fe1b50d6423d3a6bd4616e8d63c0e"
    );
}

#[test]
fn the_ztreamer_image_tag_matches_the_native_runtime_commit() {
    // Docker and native runtimes must run the same ztreamer; the image tag is the short commit.
    let pins: serde_json::Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../native/runtime.json"
    )))
    .unwrap();
    let commit = pins["ztreamer_commit"].as_str().unwrap();
    let tag = ZTREAMER_IMAGE
        .split_once(":sha-")
        .and_then(|(_, tag)| tag.split_once('@'))
        .map(|(tag, _)| tag)
        .unwrap();
    assert!(
        tag.len() >= 7 && commit.starts_with(tag),
        "image tag sha-{tag} does not match ztreamer_commit {commit}"
    );
}
