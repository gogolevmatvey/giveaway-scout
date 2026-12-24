//! Authenticated update metadata and packages, independent of the GUI runtime.
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use minisign_verify::Signature;
use semver::Version;
use serde::{Deserialize, Serialize};
use url::Url;

mod channel;
pub use channel::{MANIFEST_URL, parse_public_key};

pub const MAX_PACKAGE_BYTES: usize = 256 * 1024 * 1024;
/// Limit on the outer Base64 value used in Tauri's manifest and .sig files.
pub const MAX_SIGNATURE_BYTES: usize = 16 * 1024;
const WINDOWS_X64: &str = "windows-x86_64";
pub const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
pub const MAX_NOTES_CHARS: usize = 20_000;

#[derive(Clone, Copy, Debug)]
pub struct UpdateConfig {
    pub endpoint: &'static str,
    pub public_key: &'static str,
}

include!(concat!(env!("OUT_DIR"), "/release_config.rs"));

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCandidate {
    pub version: String,
    pub notes: String,
    #[serde(skip)]
    pub notes_by_language: BTreeMap<String, String>,
    pub url: Url,
    pub signature: String,
    pub filename: String,
}

#[derive(Deserialize)]
struct Platform {
    url: Url,
    signature: String,
}

#[derive(Deserialize)]
struct Manifest {
    version: String,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    notes_by_language: serde_json::Value,
    platforms: BTreeMap<String, Platform>,
}

pub fn secure_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

pub fn client_policy(client: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    client
        .https_only(true)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if secure_url(attempt.url()) && attempt.previous().len() < 5 {
                attempt.follow()
            } else {
                attempt.error("unsafe or excessive update redirect")
            }
        }))
}

fn decode_signature(encoded: &str) -> Result<Signature, String> {
    if encoded.len() > MAX_SIGNATURE_BYTES {
        return Err("Update signature exceeds the size limit".to_owned());
    }
    let invalid = || "Invalid signature encoding".to_owned();
    let bytes = STANDARD.decode(encoded).map_err(|_| invalid())?;
    let text = std::str::from_utf8(&bytes).map_err(|_| invalid())?;
    // SLH-DSA binds the trusted comment directly. Ed25519 needs a fourth
    // (global signature) line, which is not part of this channel's format.
    if text.lines().count() != 3 || !text.starts_with("untrusted comment: ") {
        return Err(invalid());
    }
    Signature::decode(text).map_err(|_| invalid())
}

/// Check shape before offering an update. Authentication requires the package.
pub fn validate_signature_encoding(encoded: &str) -> Result<(), String> {
    decode_signature(encoded).map(|_| ())
}

fn signed_field<'a>(comment: &'a str, prefix: &str) -> Result<&'a str, String> {
    let mut values = comment
        .split('\t')
        .filter_map(|part| part.strip_prefix(prefix));
    let value = values
        .next()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("Missing, empty or duplicate signed field: {prefix}"))?;
    if values.next().is_some() {
        return Err(format!(
            "Missing, empty or duplicate signed field: {prefix}"
        ));
    }
    Ok(value)
}

fn authenticated_filename(
    key: &str,
    signature: &str,
    bytes: &[u8],
    version: &str,
    target: &str,
) -> Result<String, String> {
    let key = parse_public_key(key)?;
    let signature = decode_signature(signature)?;
    key.verify(bytes, &signature, false)
        .map_err(|_| "Package or trusted comment signature is invalid".to_owned())?;
    signed_filename(signature.trusted_comment(), version, target).map(str::to_owned)
}

fn signed_filename<'a>(comment: &'a str, version: &str, target: &str) -> Result<&'a str, String> {
    Version::parse(version).map_err(|_| "Invalid announced version".to_owned())?;
    if signed_field(comment, "version:")? != version {
        return Err("Signed version does not match announced version".to_owned());
    }
    if signed_field(comment, "product:")? != "giveaway-scout" {
        return Err("Signed product does not match Giveaway Scout".to_owned());
    }
    if signed_field(comment, "target:")? != target {
        return Err("Signed target does not match update target".to_owned());
    }
    signed_field(comment, "file:")
}

/// Authenticate an artifact whose original filename is known locally.
pub fn verify_signature(
    key: &str,
    signature: &str,
    bytes: &[u8],
    version: &str,
    filename: &str,
    target: &str,
) -> Result<(), String> {
    if authenticated_filename(key, signature, bytes, version, target)? != filename {
        return Err("Signed filename does not match package filename".to_owned());
    }
    Ok(())
}

fn matches_download_name(url: &Url, filename: &str) -> bool {
    // GitHub normalizes spaces to dots. Never use that alias as the local
    // filename when checking the original name in the trusted comment.
    let base = url
        .path_segments()
        .and_then(|mut segments| segments.next_back());
    base.is_some_and(|s| s == filename.replace(' ', "%20") || s == filename.replace(' ', "."))
}

/// The GUI also installs AppImages, NSIS ARM64 and macOS archives. Tauri
/// checks the signed version, but only Scout knows the product and target.
pub fn verify_download(
    key: &str,
    signature: &str,
    bytes: &[u8],
    version: &str,
    url: &Url,
    target: &str,
) -> Result<(), String> {
    let name = authenticated_filename(key, signature, bytes, version, target)?;
    let expected_kind = match target {
        WINDOWS_X64 => name == format!("Giveaway Scout_{version}_x64-setup.exe"),
        "windows-aarch64" => name.ends_with("_arm64-setup.exe"),
        "linux-x86_64" | "linux-aarch64" => name.ends_with(".AppImage"),
        "darwin-aarch64" => name.ends_with(".app.tar.gz"),
        _ => false,
    };
    if !expected_kind || !secure_url(url) || !matches_download_name(url, &name) {
        return Err("Signed filename does not match download URL or target".to_owned());
    }
    Ok(())
}

pub fn parse_manifest(
    bytes: &[u8],
    current_version: &str,
) -> Result<Option<UpdateCandidate>, String> {
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err("Update manifest exceeds the size limit".to_owned());
    }
    let manifest: Manifest =
        serde_json::from_slice(bytes).map_err(|_| "Invalid update manifest".to_owned())?;
    let current =
        Version::parse(current_version).map_err(|_| "Invalid current version".to_owned())?;
    let available =
        Version::parse(&manifest.version).map_err(|_| "Invalid update version".to_owned())?;
    if !available.cmp_precedence(&current).is_gt() {
        return Ok(None);
    }
    let target = manifest
        .platforms
        .get(WINDOWS_X64)
        .ok_or_else(|| "Update does not support Windows x64".to_owned())?;
    if !secure_url(&target.url) {
        return Err("Update package requires a safe HTTPS URL".to_owned());
    }
    validate_signature_encoding(&target.signature)?;
    let filename = format!("Giveaway Scout_{}_x64-setup.exe", manifest.version);
    if !matches_download_name(&target.url, &filename) {
        return Err("Unexpected Windows update package filename".to_owned());
    }
    Ok(Some(UpdateCandidate {
        version: manifest.version,
        notes: manifest.notes.chars().take(MAX_NOTES_CHARS).collect(),
        notes_by_language: ["en", "ru"]
            .into_iter()
            .filter_map(|lang| {
                let text = manifest.notes_by_language.get(lang)?.as_str()?.trim();
                (!text.is_empty()).then(|| {
                    (
                        lang.to_owned(),
                        text.chars().take(MAX_NOTES_CHARS).collect(),
                    )
                })
            })
            .collect(),
        url: target.url.clone(),
        signature: target.signature.clone(),
        filename,
    }))
}

async fn bounded_response(
    mut response: reqwest::Response,
    limit: usize,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<Vec<u8>, String> {
    let declared_length = response
        .headers()
        .get(reqwest::header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok());
    if response
        .content_length()
        .is_some_and(|size| size > limit as u64)
        || declared_length.is_some_and(|size| size > limit as u64)
    {
        return Err("Update response exceeds the size limit".to_owned());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|error| error.to_string())? {
        if bytes.len().saturating_add(chunk.len()) > limit {
            return Err("Update response exceeds the size limit".to_owned());
        }
        bytes.extend_from_slice(&chunk);
        progress(bytes.len() as u64, declared_length);
    }
    Ok(bytes)
}

pub async fn check(
    config: UpdateConfig,
    current_version: &str,
) -> Result<Option<UpdateCandidate>, String> {
    if config.endpoint != MANIFEST_URL {
        return Err("Unexpected update endpoint".to_owned());
    }
    parse_public_key(config.public_key)?;
    let response = client_policy(reqwest::Client::builder())
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|error| error.to_string())?
        .get(config.endpoint)
        .send()
        .await
        .map_err(|error| error.to_string())?
        .error_for_status()
        .map_err(|error| error.to_string())?;
    if response.status() == reqwest::StatusCode::NO_CONTENT {
        return Ok(None);
    }
    parse_manifest(
        &bounded_response(response, MAX_MANIFEST_BYTES, |_, _| {}).await?,
        current_version,
    )
}

pub async fn download(
    config: UpdateConfig,
    candidate: &UpdateCandidate,
) -> Result<Vec<u8>, String> {
    download_with_progress(config, candidate, |_, _| {}).await
}

pub async fn download_with_progress(
    config: UpdateConfig,
    candidate: &UpdateCandidate,
    progress: impl FnMut(u64, Option<u64>),
) -> Result<Vec<u8>, String> {
    if !secure_url(&candidate.url) {
        return Err("Update package requires HTTPS".to_owned());
    }
    let response = client_policy(reqwest::Client::builder())
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|error| error.to_string())?
        .get(candidate.url.clone())
        .send()
        .await
        .map_err(|error| error.to_string())?
        .error_for_status()
        .map_err(|error| error.to_string())?;
    let bytes = bounded_response(response, MAX_PACKAGE_BYTES, progress).await?;
    verify_download(
        config.public_key,
        &candidate.signature,
        &bytes,
        &candidate.version,
        &candidate.url,
        WINDOWS_X64,
    )?;
    Ok(bytes)
}

/// A private, authenticated setup with a read handle that denies writes on
/// Windows until CreateProcess has opened the executable image.
pub struct StagedInstaller {
    _file: File,
    directory: tempfile::TempDir,
    path: PathBuf,
}

pub fn stage_installer(
    public_key: &str,
    signature: &str,
    version: &str,
    filename: &str,
    bytes: &[u8],
) -> Result<StagedInstaller, String> {
    let expected = format!("Giveaway Scout_{version}_x64-setup.exe");
    if filename != expected
        || Version::parse(version).is_err()
        || Path::new(filename).file_name() != Some(std::ffi::OsStr::new(filename))
    {
        return Err("Invalid installer filename/version".to_owned());
    }
    if bytes.len() > MAX_PACKAGE_BYTES {
        return Err("Update package exceeds the size limit".to_owned());
    }
    verify_signature(public_key, signature, bytes, version, filename, WINDOWS_X64)?;
    let directory = tempfile::Builder::new()
        .prefix("giveaway-scout-update-")
        .tempdir()
        .map_err(|error| error.to_string())?;
    let path = directory.path().join(filename);
    let mut writer = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|error| error.to_string())?;
    writer
        .write_all(bytes)
        .and_then(|()| writer.sync_all())
        .map_err(|error| error.to_string())?;
    drop(writer);
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1); // FILE_SHARE_READ: another process cannot modify it.
    }
    let mut file = options.open(&path).map_err(|error| error.to_string())?;
    let mut staged = Vec::new();
    Read::by_ref(&mut file)
        .take(MAX_PACKAGE_BYTES as u64 + 1)
        .read_to_end(&mut staged)
        .map_err(|error| error.to_string())?;
    verify_signature(
        public_key,
        signature,
        &staged,
        version,
        filename,
        WINDOWS_X64,
    )?;
    Ok(StagedInstaller {
        directory,
        path,
        _file: file,
    })
}

pub fn installer_arguments(parent_pid: u32, restart_gui: bool) -> Vec<String> {
    let mut arguments = vec![
        "/P".into(),
        "/UPDATE".into(),
        format!("/WAITPID={parent_pid}"),
    ];
    if restart_gui {
        arguments.push("/R".into());
    }
    arguments
}

impl StagedInstaller {
    /// Launch first, then let the caller shut down. Spawn failure therefore
    /// leaves the existing monitoring runtime usable. Setup waits for this PID.
    pub fn launch(self, parent_pid: u32, restart_gui: bool) -> Result<(), String> {
        #[cfg(windows)]
        {
            std::process::Command::new(&self.path)
                .args(installer_arguments(parent_pid, restart_gui))
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map_err(|error| error.to_string())?;
            let _directory = self.directory.keep();
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let _ = (&self.path, &self.directory, parent_pid, restart_gui);
            Err("Installing updates this way is supported on Windows only".to_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use minisign::{KeyAlgorithm, KeyPair};
    use std::{io::Cursor, sync::LazyLock};

    const SETUP: &str = "Giveaway Scout_1.2.3_x64-setup.exe";
    static FIXTURE: LazyLock<(String, String, Vec<u8>)> =
        LazyLock::new(|| signed(KeyAlgorithm::SlhDsa));

    fn signed(algorithm: KeyAlgorithm) -> (String, String, Vec<u8>) {
        let keys = KeyPair::generate_unencrypted_keypair(algorithm).unwrap();
        let bytes = b"ephemeral signed fixture, never an executable".to_vec();
        let comment = format!(
            "timestamp:0\tfile:{SETUP}\tversion:1.2.3\ttarget:{WINDOWS_X64}\tproduct:giveaway-scout"
        );
        let signature = minisign::sign(
            Some(&keys.pk),
            &keys.sk,
            Cursor::new(&bytes),
            Some(&comment),
            None,
        )
        .unwrap();
        (
            STANDARD.encode(keys.pk.to_box().unwrap().into_string()),
            STANDARD.encode(signature.to_string()),
            bytes,
        )
    }

    #[test]
    fn authenticates_package_and_signed_metadata() {
        let (key, sig, bytes) = &*FIXTURE;
        verify_signature(key, sig, bytes, "1.2.3", SETUP, WINDOWS_X64).unwrap();
        assert!(verify_signature(key, sig, b"changed", "1.2.3", SETUP, WINDOWS_X64).is_err());
        assert!(verify_signature(key, sig, bytes, "1.2.4", SETUP, WINDOWS_X64).is_err());
        assert!(verify_signature(key, sig, bytes, "1.2.3", "different.exe", WINDOWS_X64).is_err());
        assert!(verify_signature(key, sig, bytes, "1.2.3", SETUP, "windows-aarch64").is_err());
        let other = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::SlhDsa).unwrap();
        let wrong = STANDARD.encode(other.pk.to_box().unwrap().into_string());
        assert!(verify_signature(&wrong, sig, bytes, "1.2.3", SETUP, WINDOWS_X64).is_err());
    }

    #[test]
    fn metadata_requires_one_exact_value_for_each_field() {
        let fields = [
            "version:1.2.3",
            "file:setup.exe",
            "product:giveaway-scout",
            "target:windows-x86_64",
        ];
        let correct = fields.join("\t");
        assert_eq!(
            signed_filename(&correct, "1.2.3", WINDOWS_X64).unwrap(),
            "setup.exe"
        );
        for field in fields {
            let missing = correct.replace(field, "");
            let duplicate = format!("{correct}\t{field}");
            let empty = correct.replace(field, &format!("{}:", field.split_once(':').unwrap().0));
            for bad in [missing, duplicate, empty] {
                assert!(
                    signed_filename(&bad, "1.2.3", WINDOWS_X64).is_err(),
                    "{bad}"
                );
            }
        }
        assert!(
            signed_filename(
                &correct.replace("giveaway-scout", "other"),
                "1.2.3",
                WINDOWS_X64
            )
            .is_err()
        );
    }

    #[test]
    fn no_legacy_key_or_signature_fallback() {
        let (key, sig, bytes) = signed(KeyAlgorithm::Ed25519);
        assert!(parse_public_key(&key).is_err());
        assert!(validate_signature_encoding(&sig).is_err());
        assert!(verify_signature(&key, &sig, &bytes, "1.2.3", SETUP, WINDOWS_X64).is_err());
        assert!(verify_signature(&FIXTURE.0, &sig, &bytes, "1.2.3", SETUP, WINDOWS_X64).is_err());
        assert!(validate_signature_encoding("").is_err());
        assert!(validate_signature_encoding(&"A".repeat(MAX_SIGNATURE_BYTES + 1)).is_err());
        let mut altered = STANDARD.decode(&FIXTURE.1).unwrap();
        let last = altered
            .iter()
            .rposition(|b| b.is_ascii_alphanumeric())
            .unwrap();
        altered[last] ^= 1;
        assert!(
            verify_signature(
                &FIXTURE.0,
                &STANDARD.encode(altered),
                &bytes,
                "1.2.3",
                SETUP,
                WINDOWS_X64
            )
            .is_err()
        );
    }

    fn manifest(version: &str, url: &str) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({"version":version,"platforms":{"windows-x86_64":{"url":url,"signature":FIXTURE.1}}})).unwrap()
    }

    #[test]
    fn checks_version_target_and_filename() {
        let url = "https://example.invalid/Giveaway.Scout_1.2.3_x64-setup.exe";
        assert!(
            parse_manifest(&manifest("1.2.3", url), "1.2.2")
                .unwrap()
                .is_some()
        );
        assert!(
            parse_manifest(&manifest("1.2.3", url), "1.2.3")
                .unwrap()
                .is_none()
        );
        assert!(
            parse_manifest(&manifest("1.2.3", url), "1.3.0")
                .unwrap()
                .is_none()
        );
        assert!(
            parse_manifest(
                &manifest("1.2.3", "http://example.invalid/setup.exe"),
                "1.2.2"
            )
            .is_err()
        );
        assert!(
            parse_manifest(
                &manifest("1.2.3", "https://example.invalid/other.exe"),
                "1.2.2"
            )
            .is_err()
        );
        assert!(parse_manifest(&vec![b' '; MAX_MANIFEST_BYTES + 1], "1.2.2").is_err());
        assert!(parse_manifest(br#"{"version":"1.2.3","platforms":{}}"#, "1.2.2").is_err());
    }

    #[test]
    fn cli_manifest_keeps_the_legacy_notes_when_translations_are_present() {
        let response = serde_json::json!({
            "version": "1.2.3",
            "notes": "Legacy notes",
            "notes_by_language": { "ru": "Обновление", "en": "Update" },
            "platforms": { "windows-x86_64": {
                "url": "https://example.invalid/Giveaway.Scout_1.2.3_x64-setup.exe",
                "signature": FIXTURE.1,
            }}
        });
        let candidate = parse_manifest(&serde_json::to_vec(&response).unwrap(), "1.2.2")
            .unwrap()
            .unwrap();
        assert_eq!(candidate.notes, "Legacy notes");
    }

    #[test]
    fn rejects_unsafe_transport() {
        for value in [
            "http://example.invalid/a",
            "https://user@example.invalid/a",
            "https://example.invalid/a#fragment",
        ] {
            assert!(!secure_url(&Url::parse(value).unwrap()));
        }
        assert!(secure_url(
            &Url::parse("https://example.invalid/a").unwrap()
        ));
    }

    #[tokio::test]
    async fn bounds_content_length_and_actual_body_independently() {
        let response = reqwest::Response::from(
            http::Response::builder()
                .header("content-length", "100")
                .body(b"small".to_vec())
                .unwrap(),
        );
        assert!(bounded_response(response, 16, |_, _| {}).await.is_err());
        let response = reqwest::Response::from(http::Response::new(vec![b'x'; 17]));
        assert!(bounded_response(response, 16, |_, _| {}).await.is_err());
        let response = reqwest::Response::from(http::Response::new(b"small".to_vec()));
        let mut received = 0;
        assert_eq!(
            bounded_response(response, 16, |n, _| received = n)
                .await
                .unwrap(),
            b"small"
        );
        assert_eq!(received, 5);
        let error = client_policy(reqwest::Client::builder())
            .build()
            .unwrap()
            .get("http://127.0.0.1:1/")
            .send()
            .await
            .unwrap_err();
        assert!(error.is_builder());
    }

    #[test]
    fn installer_is_verified_and_handoff_is_explicit() {
        let (key, sig, bytes) = &*FIXTURE;
        let staged = stage_installer(key, sig, "1.2.3", SETUP, bytes).unwrap();
        assert_eq!(&std::fs::read(&staged.path).unwrap(), bytes);
        #[cfg(windows)]
        assert!(
            std::fs::OpenOptions::new()
                .write(true)
                .open(&staged.path)
                .is_err()
        );
        let directory = staged.directory.path().to_path_buf();
        drop(staged);
        assert!(!directory.exists());
        assert!(stage_installer(key, sig, "1.2.3", SETUP, b"changed").is_err());
        assert_eq!(
            installer_arguments(42, false),
            ["/P", "/UPDATE", "/WAITPID=42"]
        );
        assert_eq!(
            installer_arguments(42, true),
            ["/P", "/UPDATE", "/WAITPID=42", "/R"]
        );
    }
}
