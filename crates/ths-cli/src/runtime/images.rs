use super::*;

pub(super) const APP_IMAGE_REPOSITORY: &str = "ghcr.io/zcashlabs/thus-spoke-zakura-app";
/// Zakura with ztreamer's embedded lightwalletd-compatible gRPC server. Its tag names the
/// ztreamer commit that `native/runtime.json` pins for the native runtime.
pub(super) const ZTREAMER_IMAGE: &str = "ghcr.io/zcashlabs/ztreamer:sha-1213606@sha256:ad249e695d765d0253d79fc3141435b2021fe1b50d6423d3a6bd4616e8d63c0e";
/// The `--index-map-size` of ztreamer's index, in bytes (1 GiB), for both the Docker and the
/// native runtime.
pub(super) const ZTREAMER_INDEX_MAP_SIZE: &str = "1073741824";
pub(super) fn app_image() -> String {
    format!("{APP_IMAGE_REPOSITORY}:{}", env!("CARGO_PKG_VERSION"))
}

impl Runtime {
    pub fn build(&self, dev: bool) -> Result<()> {
        self.doctor(false)?;
        build_project_images(dev)?;
        ensure_image(ZTREAMER_IMAGE)?;
        println!("Runtime images are ready.");
        Ok(())
    }

    pub fn pull(&self) -> Result<()> {
        self.doctor(false)?;
        for image in [app_image(), ZTREAMER_IMAGE.to_owned()] {
            println!("Pulling {image}…");
            docker(["pull", &image])?;
        }
        println!("Runtime images are ready.");
        Ok(())
    }
}

/// Bounds a pull only to end a hung download; a slow first download must still finish.
const IMAGE_PULL_CAP: Duration = Duration::from_secs(30 * 60);

/// Pulls this launcher's images that are not present, so `--docker` works after an install that
/// fetched only the native runtime. Callers check that Docker is reachable first and hold the
/// instance, so `stop` and Ctrl+C cancel a pull. Docker's progress goes to stderr because
/// `--json start` and the `run` child own stdout. Source builds never pull: a published image
/// with their version tag would not contain local changes.
pub(super) fn pull_missing_images(docker: &LifecycleDocker<'_>) -> Result<()> {
    if !cfg!(feature = "release-distribution") {
        return Ok(());
    }
    let pull = docker.scoped(Deadline::after(IMAGE_PULL_CAP), IMAGE_PULL_CAP);
    for image in [app_image(), ZTREAMER_IMAGE.to_owned()] {
        // Any other inspection failure is left to `startup_require_image`'s diagnosis.
        if docker
            .execute(
                &["image", "inspect", "--format", "{{.Id}}", &image],
                OutputMode::Capture,
            )
            .is_ok()
        {
            continue;
        }
        eprintln!("Pulling {image}…");
        pull.execute(&["pull", &image], OutputMode::InheritStderr)
            .map_err(|error| anyhow!("{error}").context(format!("pulling {image}")))?;
    }
    Ok(())
}

pub(super) fn ensure_image(image: &str) -> Result<()> {
    if docker_output(["image", "inspect", image]).is_err() {
        println!("Pulling {image}…");
        docker(["pull", image])?;
    }
    Ok(())
}
pub(super) fn build_project_images(dev: bool) -> Result<()> {
    let project_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    if !project_root.join("Dockerfile").is_file() {
        bail!(
            "cannot build images: project source is unavailable at {}",
            project_root.display()
        );
    }

    let app_image = app_image();
    if dev {
        println!("Building {app_image} with the Rust development profile…");
        docker_inherit_in(
            &[
                "build",
                "--build-arg",
                "RUST_PROFILE=dev-runtime",
                "-t",
                &app_image,
                ".",
            ],
            &project_root,
        )
    } else {
        println!("Building {app_image}…");
        docker_inherit_in(&["build", "-t", &app_image, "."], &project_root)
    }
}
