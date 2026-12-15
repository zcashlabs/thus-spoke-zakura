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
        ZAKURA_IMAGE,
        "ghcr.io/zcashlabs/ztreamer:sha-1213606@sha256:ad249e695d765d0253d79fc3141435b2021fe1b50d6423d3a6bd4616e8d63c0e"
    );
}
