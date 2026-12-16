//! Validates the desktop path dependencies without presenting local patches as upstream code.

use super::*;

const TOKIO_PATCH: &str = "mdns-app-txt";

#[derive(Debug)]
pub(super) struct Vendor {
    revision: String,
    patched_tokio: bool,
    libspa_version: Option<String>,
    features: String,
}

impl Vendor {
    pub(super) fn load(
        directory: &Path,
        manifest: &str,
        lock: &str,
        inputs: &DependencyInputs,
    ) -> Result<Option<Self>, Error> {
        let manifest = manifest
            .parse::<DocumentMut>()
            .map_err(|error| Error::new(error.to_string()))?;
        let tables = dependency_tables(&manifest);
        let video = tables
            .iter()
            .flat_map(|table| table.iter())
            .find_map(|(alias, item)| {
                (dependency_string(item, "package").unwrap_or(alias) == "moq-video").then_some(item)
            });
        let moq_patch = manifest
            .get("patch")
            .and_then(|patch| patch.get("https://github.com/moq-dev/moq"));
        let video_patch = moq_patch
            .and_then(|patch| patch.get("moq-video"))
            .and_then(|item| dependency_string(item, "path"));
        let video_directory = match (
            video.and_then(|item| dependency_string(item, "path")),
            video_patch,
        ) {
            (Some("vendor/moq-video"), None) => "vendor/moq-video",
            (None, Some("../linux/vendor/moq-video")) => "../linux/vendor/moq-video",
            (_, Some(_)) => return Err(Error::new("unrecognized moq-video vendor patch")),
            _ => return Ok(None),
        };
        let read = |relative: &str| {
            let path = directory.join(relative);
            println!("cargo:rerun-if-changed={}", path.display());
            read_utf8(&path)
        };
        let metadata = read(&format!("{video_directory}/VENDORED.md"))?;
        let revision = validate_video_metadata(&metadata, inputs)?;
        let video_manifest = read(&format!("{video_directory}/Cargo.toml"))?;
        let video_inputs = DependencyInputs::parse(&video_manifest, lock)?;
        if video_inputs.revision != revision
            || video_inputs.repository_identity != inputs.repository_identity
        {
            return Err(Error::new(
                "vendored moq-video dependencies do not match its recorded baseline",
            ));
        }
        validate_path_lock(lock, "moq-video", &video_inputs.app_version)?;

        let tokio_patch = moq_patch.and_then(|patch| patch.get("moq-tokio"));
        if let Some(patch) = tokio_patch {
            if dependency_string(patch, "path") != Some("vendor/moq-tokio") {
                return Err(Error::new("unrecognized moq-tokio vendor patch"));
            }
            validate_tokio(
                &read("vendor/moq-tokio/VENDORED.toml")?,
                &read("vendor/moq-tokio/Cargo.toml")?,
                lock,
                inputs,
            )?;
        }

        let libspa_version = if video_patch.is_some() {
            None
        } else {
            if manifest
                .get("patch")
                .and_then(|item| item.get("crates-io"))
                .and_then(|item| item.get("libspa"))
                .and_then(|item| dependency_string(item, "path"))
                != Some("vendor/libspa")
            {
                return Err(Error::new("Linux libspa patch must use vendor/libspa"));
            }
            let libspa = read("vendor/libspa/Cargo.toml")?
                .parse::<DocumentMut>()
                .map_err(|error| Error::new(format!("invalid libspa manifest: {error}")))?;
            let libspa_version = libspa["package"]["version"]
                .as_str()
                .ok_or_else(|| Error::new("libspa manifest has no package.version"))?
                .to_owned();
            let libspa_metadata = read("vendor/libspa/VENDORED.md")?;
            if metadata_value(&libspa_metadata, "source_version")? != libspa_version {
                return Err(Error::new(
                    "vendored libspa version does not match VENDORED.md",
                ));
            }
            validate_path_lock(lock, "libspa", &libspa_version)?;
            Some(libspa_version)
        };
        let mut features = Vec::new();
        for table in tables {
            for (name, item) in table {
                if !name.starts_with("moq-") {
                    continue;
                }
                if let Some(array) = item.get("features").and_then(Item::as_array) {
                    let values = array
                        .iter()
                        .map(|value| {
                            value
                                .as_str()
                                .ok_or_else(|| Error::new("dependency feature must be text"))
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    features.push(format!("{name}:{}", values.join(",")));
                }
            }
        }
        features.sort();
        Ok(Some(Self {
            revision,
            patched_tokio: tokio_patch.is_some(),
            libspa_version,
            features: features.join(";"),
        }))
    }

    pub(super) fn dependency_suffix(&self) -> String {
        let mut suffix = format!(";vendored/moq-video@{}", self.revision);
        if self.patched_tokio {
            suffix.push_str(&format!(
                ";vendored/moq-tokio@{}+{TOKIO_PATCH}",
                self.revision
            ));
        }
        suffix
    }

    pub(super) fn record(&self) -> String {
        let libspa = self
            .libspa_version
            .as_ref()
            .map(|v| format!("libspa_source=vendored-{v}\n"))
            .unwrap_or_default();
        format!(
            "moq_video_source=vendored\nmoq_video_revision={}\n{}cargo_features={}\n",
            self.revision, libspa, self.features
        )
    }
}

fn validate_tokio(
    metadata: &str,
    manifest: &str,
    lock: &str,
    inputs: &DependencyInputs,
) -> Result<(), Error> {
    let metadata = metadata
        .parse::<DocumentMut>()
        .map_err(|error| Error::new(format!("invalid moq-tokio vendor record: {error}")))?;
    let field = |key: &str| metadata.get(key).and_then(Item::as_str);
    let tokio = DependencyInputs::parse(manifest, lock)?;
    let manifest = manifest
        .parse::<DocumentMut>()
        .map_err(|error| Error::new(format!("invalid moq-tokio manifest: {error}")))?;
    let package = &manifest["package"];
    if field("name") != Some("moq-tokio")
        || field("repository") != Some("https://github.com/moq-dev/moq")
        || field("source_path") != Some("rs/moq-tokio")
        || field("license") != Some("MIT OR Apache-2.0")
        || field("revision") != Some(&inputs.revision)
        || field("version") != Some(&tokio.app_version)
        || field("patch") != Some(TOKIO_PATCH)
        || package.get("name").and_then(Item::as_str) != field("name")
        || package.get("repository").and_then(Item::as_str) != field("repository")
        || package.get("license").and_then(Item::as_str) != field("license")
        || tokio.repository_identity != inputs.repository_identity
        || tokio.revision != inputs.revision
    {
        return Err(Error::new(
            "vendored moq-tokio does not match the application MoQ baseline",
        ));
    }
    validate_path_lock(lock, "moq-tokio", &tokio.app_version)
}

fn validate_video_metadata(metadata: &str, inputs: &DependencyInputs) -> Result<String, Error> {
    let revision = validate_revision(metadata_value(metadata, "source_revision")?)?;
    let repository = normalize_repository(metadata_value(metadata, "source_repository")?)?;
    if github_identity(&repository)? != inputs.repository_identity || revision != inputs.revision {
        return Err(Error::new(
            "vendored moq-video baseline does not match the application MoQ source",
        ));
    }
    if metadata_value(metadata, "source_path")? != "rs/moq-video" {
        return Err(Error::new(
            "vendored moq-video source_path must be rs/moq-video",
        ));
    }
    Ok(revision)
}

fn metadata_value<'a>(contents: &'a str, key: &str) -> Result<&'a str, Error> {
    let prefix = format!("{key} = `");
    let mut values = contents.lines().filter_map(|line| {
        line.strip_prefix(&prefix)
            .and_then(|value| value.strip_suffix('`'))
    });
    let value = values
        .next()
        .ok_or_else(|| Error::new(format!("vendor metadata missing {key}")))?;
    if value.is_empty() || values.next().is_some() {
        return Err(Error::new(format!(
            "vendor metadata has invalid or duplicate {key}"
        )));
    }
    Ok(value)
}

fn validate_path_lock(lock: &str, name: &str, version: &str) -> Result<(), Error> {
    let lock = lock
        .parse::<DocumentMut>()
        .map_err(|error| Error::new(error.to_string()))?;
    let packages = lock["package"]
        .as_array_of_tables()
        .ok_or_else(|| Error::new("lock has no packages"))?;
    let matches = packages
        .iter()
        .filter(|package| {
            // The macOS patch must replace the only copy of the connection stack.
            // Other patches are scoped to the recorded package version.
            package.get("name").and_then(Item::as_str) == Some(name)
                && (name == "moq-tokio"
                    || package.get("version").and_then(Item::as_str) == Some(version))
        })
        .collect::<Vec<_>>();
    if matches.len() != 1
        || matches[0].get("version").and_then(Item::as_str) != Some(version)
        || matches[0].contains_key("source")
    {
        return Err(Error::new(format!(
            "Cargo.lock must resolve {name} {version} from the local vendor path"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_macos_records_the_patched_tokio_source() {
        for platform in ["mac", "windows", "linux"] {
            let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(platform);
            let manifest = read_utf8(&directory.join("Cargo.toml")).unwrap();
            let lock = read_utf8(&directory.join("Cargo.lock")).unwrap();
            let inputs = DependencyInputs::parse(&manifest, &lock).unwrap();
            let vendor = Vendor::load(&directory, &manifest, &lock, &inputs)
                .unwrap()
                .unwrap();
            let mut expected = format!(";vendored/moq-video@{}", inputs.revision);
            if platform == "mac" {
                expected.push_str(&format!(
                    ";vendored/moq-tokio@{}+mdns-app-txt",
                    inputs.revision
                ));
            }
            assert_eq!(vendor.dependency_suffix(), expected, "{platform}");
        }
    }

    #[test]
    fn rejects_a_misplaced_or_ambiguous_tokio_patch() {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../mac");
        let manifest = read_utf8(&directory.join("Cargo.toml")).unwrap();
        let lock = read_utf8(&directory.join("Cargo.lock")).unwrap();
        let inputs = DependencyInputs::parse(&manifest, &lock).unwrap();
        let wrong_path = manifest.replace("vendor/moq-tokio", "other/moq-tokio");
        assert!(Vendor::load(&directory, &wrong_path, &lock, &inputs).is_err());
        let registry = lock.replace(
            "name = \"moq-tokio\"",
            "name = \"moq-tokio\"\nsource = \"registry+https://example.invalid\"",
        );
        assert!(Vendor::load(&directory, &manifest, &registry, &inputs).is_err());
        let duplicate =
            format!("{lock}\n[[package]]\nname = \"moq-tokio\"\nversion = \"0.23.0\"\n");
        assert!(Vendor::load(&directory, &manifest, &duplicate, &inputs).is_err());
    }

    #[test]
    fn rejects_stale_tokio_source_and_patch_identity() {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../mac");
        let manifest = read_utf8(&directory.join("Cargo.toml")).unwrap();
        let lock = read_utf8(&directory.join("Cargo.lock")).unwrap();
        let inputs = DependencyInputs::parse(&manifest, &lock).unwrap();
        let metadata = read_utf8(&directory.join("vendor/moq-tokio/VENDORED.toml")).unwrap();
        let tokio = read_utf8(&directory.join("vendor/moq-tokio/Cargo.toml")).unwrap();
        for wrong in [
            metadata.replace(&inputs.revision, &"a".repeat(40)),
            metadata.replace("mdns-app-txt", "other"),
            metadata.replace("rs/moq-tokio", "rs/moq-video"),
        ] {
            assert!(validate_tokio(&wrong, &tokio, &lock, &inputs).is_err());
        }
        let stale = tokio.replace(&inputs.revision, &"a".repeat(40));
        assert!(validate_tokio(&metadata, &stale, &lock, &inputs).is_err());
    }

    #[test]
    fn actual_linux_inputs_produce_vendor_and_feature_records() {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../linux");
        let manifest = read_utf8(&directory.join("Cargo.toml")).unwrap();
        let lock = read_utf8(&directory.join("Cargo.lock")).unwrap();
        let inputs = DependencyInputs::parse(&manifest, &lock).unwrap();
        let vendor = Vendor::load(&directory, &manifest, &lock, &inputs)
            .unwrap()
            .unwrap();
        assert_eq!(vendor.revision, inputs.revision);
        assert!(vendor.record().contains("libspa_source=vendored-"));
        assert!(
            vendor
                .features
                .contains("moq-video:capture,nvidia,openh264,pipewire")
        );
    }

    #[test]
    fn rejects_self_consistent_but_stale_vendor_baseline() {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../linux");
        let manifest = read_utf8(&directory.join("Cargo.toml")).unwrap();
        let lock = read_utf8(&directory.join("Cargo.lock")).unwrap();
        let inputs = DependencyInputs::parse(&manifest, &lock).unwrap();
        let metadata = read_utf8(&directory.join("vendor/moq-video/VENDORED.md")).unwrap();
        let stale = metadata.replace(&inputs.revision, &"a".repeat(40));
        let error = validate_video_metadata(&stale, &inputs).unwrap_err();
        assert!(error.to_string().contains("baseline does not match"));
    }

    #[test]
    fn rejects_registry_package_instead_of_vendor() {
        let lock = "[[package]]\nname = \"libspa\"\nversion = \"0.10.1\"\nsource = \"registry+https://example.test\"\n";
        assert!(validate_path_lock(lock, "libspa", "0.10.1").is_err());
        assert!(
            validate_path_lock(
                &lock.replace("source = \"registry+https://example.test\"\n", ""),
                "libspa",
                "0.10.1"
            )
            .is_ok()
        );
    }
    #[test]
    fn rejects_missing_and_duplicate_metadata() {
        assert!(metadata_value("", "source_revision").is_err());
        assert!(
            metadata_value(
                "source_revision = `abc`\nsource_revision = `def`\n",
                "source_revision"
            )
            .is_err()
        );
    }
}
