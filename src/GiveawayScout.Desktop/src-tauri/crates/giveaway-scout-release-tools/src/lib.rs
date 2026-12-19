//! Offline updater verification/staging, not publication or native acceptance.
//! No private-key, HTTP, installer or application-profile API exists here.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};

use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

mod bridge;
pub use bridge::{Bridge, BridgeArchive, LegacyReport};
use giveaway_scout_updater::MAX_SIGNATURE_BYTES;

pub const TARGETS: [&str; 5] = [
    "darwin-aarch64",
    "linux-aarch64",
    "linux-x86_64",
    "windows-aarch64",
    "windows-x86_64",
];
pub const MAX_PACKAGE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_NOTES_CHARS: usize = 20_000;
type Result<T> = std::result::Result<T, String>;

fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        write!(&mut hex, "{byte:02x}").expect("writing to a String cannot fail");
    }
    hex
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ReleaseProfile {
    WindowsX64,
    AllPlatforms,
}

impl ReleaseProfile {
    pub const fn targets(self) -> &'static [&'static str] {
        match self {
            Self::WindowsX64 => &["windows-x86_64"],
            Self::AllPlatforms => &TARGETS,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Artifact {
    pub target: String,
    pub path: PathBuf,
    pub signature_path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_signature_path: Option<PathBuf>,
    pub url: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReleaseInput {
    // Explicit and required: missing packages must never silently choose a
    // smaller release scope than the owner intended.
    pub release_profile: ReleaseProfile,
    pub version: String,
    pub previous_version: String,
    pub notes: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub notes_by_language: BTreeMap<String, String>,
    pub pub_date: String,
    /// Only for releases following 1.5.0. GitHub's published_at starts the clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bridge: Option<Bridge>,
    pub artifacts: Vec<Artifact>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Platform {
    url: String,
    signature: String,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: String,
    notes: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    notes_by_language: BTreeMap<String, String>,
    pub_date: String,
    platforms: BTreeMap<String, Platform>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifiedArtifact {
    pub target: String,
    pub filename: String,
    /// Hosted filename; the signature is still checked against `filename`.
    pub download_filename: String,
    pub size: u64,
    pub sha256: String,
    pub package_format_verified: bool,
    pub payload_architecture_verified: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub schema_version: u32,
    pub release_profile: ReleaseProfile,
    pub version: String,
    /// SHA-256 of the trimmed Tauri base64 public-key text, not a private key.
    pub updater_public_key_sha256: String,
    /// SHA-256 of latest-v2.json (SLH-DSA).
    pub manifest_sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bridge_published_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub legacy: Option<LegacyReport>,
    pub updater_signatures_verified: bool,
    pub platform_signing_verified: bool,
    pub native_acceptance_verified: bool,
    pub public_release_ready: bool,
    pub files: Vec<VerifiedArtifact>,
}

pub use giveaway_scout_updater::verify_signature;

fn read_limited(path: &Path, maximum: u64) -> Result<Vec<u8>> {
    let file =
        File::open(path).map_err(|error| format!("Cannot open {}: {error}", path.display()))?;
    let metadata = file.metadata().map_err(|error| error.to_string())?;
    if !metadata.is_file() || metadata.len() > maximum {
        return Err("File exceeds size limit or is not regular".to_owned());
    }
    let mut bytes = Vec::new();
    file.take(maximum + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > maximum {
        return Err("File exceeds size limit".to_owned());
    }
    Ok(bytes)
}

fn text_file(path: &Path, maximum: u64) -> Result<String> {
    String::from_utf8(read_limited(path, maximum)?)
        .map_err(|_| "Expected a UTF-8 text file".to_owned())
}

fn source_file(root: &Path, relative: &Path) -> Result<PathBuf> {
    if relative.as_os_str().is_empty()
        || relative.to_string_lossy().contains('\\')
        || relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(
            "Package/signature path must be portable and relative without traversal".to_owned(),
        );
    }
    let mut path = root.to_path_buf();
    for component in relative.components() {
        path.push(component);
        if fs::symlink_metadata(&path)
            .map_err(|error| error.to_string())?
            .file_type()
            .is_symlink()
        {
            return Err("Package/signature symlinks are not accepted".to_owned());
        }
    }
    let resolved = path.canonicalize().map_err(|error| error.to_string())?;
    if !resolved.starts_with(root) {
        return Err("Package/signature escapes input directory".to_owned());
    }
    Ok(resolved)
}

fn filename(path: &Path) -> Result<String> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("Invalid package filename")?;
    if name.is_empty()
        || name.trim() != name
        || name.starts_with('.')
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || " ._-".contains(c))
    {
        return Err("Package filename is not portable".to_owned());
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(prefix)
                .is_some_and(|number| number.len() == 1 && number.as_bytes()[0].is_ascii_digit())
        })
    {
        return Err("Reserved Windows device filename is not portable".to_owned());
    }
    Ok(name.to_owned())
}

fn valid_kind(target: &str, name: &str, version: &str) -> bool {
    match target {
        "darwin-aarch64" => name.ends_with(".app.tar.gz"),
        "linux-aarch64" | "linux-x86_64" => name.ends_with(".AppImage"),
        "windows-aarch64" => name.ends_with("_arm64-setup.exe"),
        "windows-x86_64" => name == format!("Giveaway Scout_{version}_x64-setup.exe"),
        _ => false,
    }
}

fn safe_url(text: &str, filename: &str, version: &str) -> Result<(String, String)> {
    let url = url::Url::parse(text).map_err(|_| "Invalid package URL".to_owned())?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.query().is_some()
    {
        return Err(
            "Package URL must be stable HTTPS without credentials/query/fragment".to_owned(),
        );
    }
    let mut expected = url.clone();
    expected
        .path_segments_mut()
        .map_err(|_| "Invalid package URL path".to_owned())?
        .pop()
        .push(filename);
    if expected == url {
        return Ok((url.to_string(), filename.to_owned()));
    }
    // GitHub normalizes spaces in uploaded asset names to dots. This changes
    // only the transport filename, never the bytes, signed filename or version.
    // Restrict the alias to our exact repository and the signed release tag.
    let hosted_name = filename.replace(' ', ".");
    let mut github =
        url::Url::parse("https://github.com/gogolevmatvey/giveaway-scout/releases/download/")
            .map_err(|_| "Invalid GitHub release URL".to_owned())?;
    github
        .path_segments_mut()
        .map_err(|_| "Invalid GitHub release path".to_owned())?
        .pop_if_empty()
        .push(&format!("v{version}"))
        .push(&hosted_name);
    if hosted_name != filename && github == url {
        return Ok((url.to_string(), hosted_name));
    }
    Err("URL basename does not match the signed package filename".to_owned())
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| error.to_string())?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|error| error.to_string())
}

/// Produces only a new local staging snapshot. Publication, platform signing,
/// payload architecture and native update acceptance remain separate gates.
pub fn prepare(input_path: &Path, public_key_path: &Path, output: &Path) -> Result<Report> {
    prepare_with_legacy_key(input_path, public_key_path, output, None)
}

pub fn prepare_with_legacy_key(
    input_path: &Path,
    public_key_path: &Path,
    output: &Path,
    legacy_public_key_path: Option<&Path>,
) -> Result<Report> {
    if fs::symlink_metadata(output).is_ok() {
        return Err("Output already exists; refusing to replace it".to_owned());
    }
    let input_path = input_path
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let root = input_path.parent().ok_or("Input directory is missing")?;
    let mut input: ReleaseInput = serde_json::from_slice(&read_limited(&input_path, 1024 * 1024)?)
        .map_err(|error| format!("Invalid release input: {error}"))?;
    let version =
        Version::parse(&input.version).map_err(|_| "Invalid release version".to_owned())?;
    let previous = Version::parse(&input.previous_version)
        .map_err(|_| "Invalid previous version".to_owned())?;
    if version.to_string() != input.version || !version.cmp_precedence(&previous).is_gt() {
        return Err(
            "Release must be canonical semver and strictly newer than previousVersion".to_owned(),
        );
    }
    if input.notes.chars().count() > MAX_NOTES_CHARS {
        return Err("Release notes exceed the size limit".to_owned());
    }
    for (language, notes) in &input.notes_by_language {
        if !matches!(language.as_str(), "ru" | "en") {
            return Err(format!("Unsupported release notes language: {language}"));
        }
        if notes.trim().is_empty() || notes.chars().count() > MAX_NOTES_CHARS {
            return Err(format!("Empty or oversized release notes for {language}"));
        }
    }
    let date = OffsetDateTime::parse(&input.pub_date, &Rfc3339)
        .map_err(|_| "Invalid pubDate".to_owned())?;
    if date.unix_timestamp() < 0 || date > OffsetDateTime::now_utc() + time::Duration::minutes(10) {
        return Err("Release date is invalid or in the future".to_owned());
    }
    let targets: BTreeSet<_> = input
        .artifacts
        .iter()
        .map(|artifact| artifact.target.as_str())
        .collect();
    let expected: BTreeSet<_> = input.release_profile.targets().iter().copied().collect();
    if input.artifacts.len() != expected.len() || targets != expected {
        return Err(
            "Exactly one updater artifact for every target in the selected release profile is required"
                .to_owned(),
        );
    }
    let key = text_file(public_key_path, 8192)?;
    let parent = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let stage = tempfile::Builder::new()
        .prefix(".giveaway-scout-updater-")
        .tempdir_in(parent)
        .map_err(|error| error.to_string())?;
    let packages = stage.path().join("packages");
    fs::create_dir(&packages).map_err(|error| error.to_string())?;
    let mut manifest = Manifest {
        version: input.version.clone(),
        notes: std::mem::take(&mut input.notes),
        notes_by_language: std::mem::take(&mut input.notes_by_language),
        pub_date: date.format(&Rfc3339).map_err(|error| error.to_string())?,
        platforms: BTreeMap::new(),
    };
    let mut files = Vec::new();
    input
        .artifacts
        .sort_by(|left, right| left.target.cmp(&right.target));
    let mut names = BTreeSet::new();
    let mut download_names = BTreeSet::new();
    for artifact in &input.artifacts {
        let path = source_file(root, &artifact.path)?;
        let name = filename(&path)?;
        if !valid_kind(&artifact.target, &name, &input.version)
            || !names.insert(name.to_ascii_lowercase())
        {
            return Err("Wrong updater artifact kind or duplicate filename".to_owned());
        }
        let (url, download_filename) = safe_url(&artifact.url, &name, &input.version)?;
        if !download_names.insert(download_filename.to_ascii_lowercase()) {
            return Err("Duplicate hosted package filename".to_owned());
        }
        let bytes = read_limited(&path, MAX_PACKAGE_BYTES)?;
        if bytes.is_empty() {
            return Err("Empty updater package".to_owned());
        }
        let signature = text_file(
            &source_file(root, &artifact.signature_path)?,
            MAX_SIGNATURE_BYTES as u64,
        )?
        .trim()
        .to_owned();
        verify_signature(
            key.trim(),
            &signature,
            &bytes,
            &input.version,
            &name,
            &artifact.target,
        )?;
        // Copy the exact bytes verified above, not a second read of the source.
        write_new(&packages.join(&download_filename), &bytes)?;
        write_new(
            &packages.join(format!("{download_filename}.slh-dsa.sig")),
            signature.as_bytes(),
        )?;
        files.push(VerifiedArtifact {
            target: artifact.target.clone(),
            filename: name,
            download_filename,
            size: bytes.len() as u64,
            sha256: sha256_hex(&bytes),
            package_format_verified: false,
            payload_architecture_verified: false,
        });
        manifest
            .platforms
            .insert(artifact.target.clone(), Platform { url, signature });
    }
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).map_err(|error| error.to_string())?;
    let legacy = bridge::verify(
        &input,
        &manifest,
        date,
        root,
        &packages,
        legacy_public_key_path,
    )?;
    if let Some(snapshot) = &legacy
        && snapshot.archived_package.is_none()
        && !files.iter().any(|file| {
            file.download_filename == snapshot.report.download_filename
                && file.sha256 == snapshot.report.package_sha256
        })
    {
        return Err("Both signatures must verify the same setup bytes".to_owned());
    }
    let report = Report {
        schema_version: 2,
        release_profile: input.release_profile,
        version: input.version,
        updater_public_key_sha256: sha256_hex(key.trim().as_bytes()),
        manifest_sha256: sha256_hex(&manifest_bytes),
        bridge_published_at: input.bridge.map(|b| b.published_at),
        legacy: legacy.as_ref().map(|snapshot| snapshot.report.clone()),
        updater_signatures_verified: true,
        platform_signing_verified: false,
        native_acceptance_verified: false,
        public_release_ready: false,
        files,
    };
    let report_bytes = serde_json::to_vec_pretty(&report).map_err(|error| error.to_string())?;
    // All verification is finished before any caller-visible output is created.
    // A commit I/O failure leaves an explicit marker; existing output is never
    // overwritten/deleted. Metadata is committed last with no-clobber semantics.
    fs::create_dir(output).map_err(|error| error.to_string())?;
    let marker = output.join("INCOMPLETE");
    write_new(
        &marker,
        b"Do not publish: local snapshot commit is incomplete.\n",
    )?;
    let destination = output.join("packages");
    fs::create_dir(&destination).map_err(|error| error.to_string())?;
    for entry in fs::read_dir(&packages).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let mut source = File::open(entry.path()).map_err(|error| error.to_string())?;
        let mut target = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(destination.join(entry.file_name()))
            .map_err(|error| error.to_string())?;
        std::io::copy(&mut source, &mut target)
            .and_then(|_| target.sync_all())
            .map_err(|error| error.to_string())?;
    }
    write_new(&output.join("verification.json"), &report_bytes)?;
    if let Some(snapshot) = legacy {
        if let Some(bytes) = snapshot.archived_package {
            fs::create_dir(output.join("legacy")).map_err(|error| error.to_string())?;
            write_new(&output.join(snapshot.report.package_path), &bytes)?;
        }
        persist_manifest(output, "latest.json", &snapshot.manifest_bytes)?;
    }
    persist_manifest(output, "latest-v2.json", &manifest_bytes)?;
    fs::remove_file(marker).map_err(|error| error.to_string())?;
    Ok(report)
}

fn persist_manifest(output: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let mut metadata =
        tempfile::NamedTempFile::new_in(output).map_err(|error| error.to_string())?;
    metadata
        .write_all(bytes)
        .and_then(|()| metadata.as_file().sync_all())
        .map_err(|error| error.to_string())?;
    metadata
        .persist_noclobber(output.join(name))
        .map_err(|error| error.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excludes_reserved_windows_devices_on_every_host() {
        for name in [
            "CON.AppImage",
            "nul.app.tar.gz",
            "PRN.AppImage",
            "COM1.AppImage",
            "LPT9.app.tar.gz",
        ] {
            assert!(filename(Path::new(name)).is_err(), "{name}");
        }
        assert!(filename(Path::new("Giveaway Scout_1.2.3_amd64.AppImage")).is_ok());
    }

    #[test]
    fn canonicalizes_url_spaces_without_allowing_a_different_filename() {
        assert_eq!(
            safe_url(
                "https://example.invalid/Giveaway Scout.AppImage",
                "Giveaway Scout.AppImage",
                "1.2.3"
            )
            .unwrap(),
            (
                "https://example.invalid/Giveaway%20Scout.AppImage".to_owned(),
                "Giveaway Scout.AppImage".to_owned()
            )
        );
        assert!(
            safe_url(
                "https://example.invalid/other.AppImage",
                "Giveaway Scout.AppImage",
                "1.2.3"
            )
            .is_err()
        );
    }
}
