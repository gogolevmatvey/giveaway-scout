//! The only Ed25519 path is offline verification of the published 1.5.0 setup.
//! Nothing in this module is linked into the installed GUI or CLI.
use std::{
    cmp::Ordering,
    path::{Path, PathBuf},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use minisign_verify::{PublicKey, Signature};
use semver::Version;
use serde::{Deserialize, Serialize};
use time::{Date, Month, OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};

use super::{
    MAX_PACKAGE_BYTES, MAX_SIGNATURE_BYTES, Manifest, Platform, ReleaseInput, Result, read_limited,
    sha256_hex, source_file, text_file, write_new,
};

const VERSION: &str = "1.5.0";
const TARGET: &str = "windows-x86_64";
const SIGNED_NAME: &str = "Giveaway Scout_1.5.0_x64-setup.exe";
const HOSTED_NAME: &str = "Giveaway.Scout_1.5.0_x64-setup.exe";
const URL: &str = "https://github.com/gogolevmatvey/giveaway-scout/releases/download/v1.5.0/Giveaway.Scout_1.5.0_x64-setup.exe";

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Bridge {
    /// Actual published_at of v1.5.0 from GitHub. Not the candidate's pubDate.
    pub published_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<BridgeArchive>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BridgeArchive {
    pub manifest_path: PathBuf,
    /// Pin from the frozen v1.5.0 release record.
    pub manifest_sha256: String,
    pub package_path: PathBuf,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyReport {
    pub version: String,
    pub updater_public_key_sha256: String,
    pub manifest_sha256: String,
    pub package_sha256: String,
    pub download_filename: String,
    pub package_path: String,
}

pub(super) struct Snapshot {
    pub report: LegacyReport,
    pub manifest_bytes: Vec<u8>,
    pub archived_package: Option<Vec<u8>>,
}

// One calendar month in UTC, clamping the day to the last day of the
// destination month. The cut-off itself belongs to the new-only channel.
fn in_window(bridge: &Bridge, candidate: OffsetDateTime) -> Result<bool> {
    let published = OffsetDateTime::parse(&bridge.published_at, &Rfc3339)
        .map_err(|_| "Invalid bridge.publishedAt")?
        .checked_to_offset(UtcOffset::UTC)
        .ok_or("Invalid bridge.publishedAt")?;
    if published.unix_timestamp() < 0
        || published > candidate
        || published > OffsetDateTime::now_utc()
    {
        return Err("Invalid bridge.publishedAt or candidate predates v1.5.0".to_owned());
    }
    let month = published.month().next();
    let year = published.year() + i32::from(month == Month::January);
    let day = published.day().min(month.length(year));
    let end = Date::from_calendar_date(year, month, day).map_err(|error| error.to_string())?;
    Ok(candidate < published.replace_date(end))
}

fn decode(text: &str) -> Result<String> {
    let bytes = STANDARD
        .decode(text.trim())
        .map_err(|_| "Invalid legacy base64")?;
    String::from_utf8(bytes).map_err(|_| "Invalid legacy UTF-8".to_owned())
}

fn verify_legacy(key: &str, signature: &str, package: &[u8]) -> Result<()> {
    if signature.len() > MAX_SIGNATURE_BYTES || package.is_empty() {
        return Err("Invalid legacy package or signature size".to_owned());
    }
    let decoded = decode(key)?;
    let raw = STANDARD
        .decode(decoded.lines().nth(1).ok_or("Missing legacy key")?)
        .map_err(|_| "Invalid legacy public key")?;
    if !raw.starts_with(b"Ed") {
        return Err("Expected the Ed25519 public key for v1.5.0".to_owned());
    }
    let key = PublicKey::decode(&decoded).map_err(|_| "Invalid legacy public key")?;
    let signature =
        Signature::decode(&decode(signature)?).map_err(|_| "Invalid legacy signature")?;
    key.verify(package, &signature, true)
        .map_err(|_| "Legacy package signature is invalid")?;
    let comment = signature.trusted_comment();
    let signed = |prefix| {
        let mut values = comment.split('\t').filter_map(|s| s.strip_prefix(prefix));
        let first = values.next()?;
        values.next().is_none().then_some(first)
    };
    if signed("file:") != Some(SIGNED_NAME)
        || !matches!(signed("version:"), Some("1.5.0" | "v1.5.0"))
    {
        return Err(
            "Expected the unique signed filename and version of the 1.5.0 setup".to_owned(),
        );
    }
    Ok(())
}

pub(super) fn verify(
    input: &ReleaseInput,
    manifest: &Manifest,
    date: OffsetDateTime,
    root: &Path,
    packages: &Path,
    key_path: Option<&Path>,
) -> Result<Option<Snapshot>> {
    let version = Version::parse(&input.version).map_err(|error| error.to_string())?;
    let phase = version.cmp_precedence(&Version::new(1, 5, 0));
    if phase != Ordering::Greater && input.bridge.is_some() {
        return Err("Only versions newer than 1.5.0 accept bridge metadata".to_owned());
    }
    for artifact in &input.artifacts {
        let expected = input.version == VERSION && artifact.target == TARGET;
        if artifact.legacy_signature_path.is_some() != expected {
            return Err(
                "legacySignaturePath is required exclusively for the 1.5.0 Windows x64 setup"
                    .to_owned(),
            );
        }
    }

    let archive = match phase {
        Ordering::Equal => {
            if input.version != VERSION {
                return Err("The bridge version must be exactly 1.5.0".to_owned());
            }
            None
        }
        Ordering::Greater => {
            let bridge = input
                .bridge
                .as_ref()
                .ok_or("Missing bridge.publishedAt for v1.5.0")?;
            if !in_window(bridge, date)? {
                if bridge.archive.is_some() || key_path.is_some() {
                    return Err("Legacy inputs are forbidden after the transition month".to_owned());
                }
                return Ok(None);
            }
            Some(
                bridge
                    .archive
                    .as_ref()
                    .ok_or("Missing bridge.archive during transition month")?,
            )
        }
        Ordering::Less => {
            if key_path.is_some() {
                return Err("Unexpected legacy public key".to_owned());
            }
            return Ok(None);
        }
    };
    let key = text_file(key_path.ok_or("Missing --legacy-public-key")?, 8192)?;
    let (manifest_bytes, package, signature) = if let Some(archive) = archive {
        let bytes = read_limited(&source_file(root, &archive.manifest_path)?, 1024 * 1024)?;
        if sha256_hex(&bytes) != archive.manifest_sha256 {
            return Err("Archived latest.json SHA-256 mismatch".to_owned());
        }
        let mut old: Manifest =
            serde_json::from_slice(&bytes).map_err(|_| "Invalid archived latest.json")?;
        if old.version != VERSION || old.platforms.len() != 1 {
            return Err("Expected a Windows-only v1.5.0 latest.json".to_owned());
        }
        let platform = old
            .platforms
            .remove(TARGET)
            .filter(|p| p.url == URL)
            .ok_or("Expected the fixed v1.5.0 setup URL")?;
        let package = read_limited(
            &source_file(root, &archive.package_path)?,
            MAX_PACKAGE_BYTES,
        )?;
        (bytes, package, platform.signature)
    } else {
        let artifact = input
            .artifacts
            .iter()
            .find(|a| a.target == TARGET)
            .ok_or("Missing 1.5.0 setup")?;
        if artifact.path.file_name().and_then(|name| name.to_str()) != Some(SIGNED_NAME)
            || artifact.url != URL
        {
            return Err("Expected the fixed v1.5.0 setup URL and filename".to_owned());
        }
        let path = artifact
            .legacy_signature_path
            .as_deref()
            .ok_or("Missing legacySignaturePath")?;
        let signature = text_file(&source_file(root, path)?, MAX_SIGNATURE_BYTES as u64)?
            .trim()
            .to_owned();
        let package = read_limited(&packages.join(HOSTED_NAME), MAX_PACKAGE_BYTES)?;
        let mut old = manifest.clone();
        old.platforms = [(
            TARGET.to_owned(),
            Platform {
                url: URL.to_owned(),
                signature: signature.clone(),
            },
        )]
        .into();
        let bytes = serde_json::to_vec_pretty(&old).map_err(|error| error.to_string())?;
        (bytes, package, signature)
    };
    verify_legacy(&key, &signature, &package)?;
    let directory = if archive.is_some() {
        "legacy"
    } else {
        write_new(
            &packages.join(format!("{HOSTED_NAME}.sig")),
            signature.as_bytes(),
        )?;
        "packages"
    };
    Ok(Some(Snapshot {
        report: LegacyReport {
            version: VERSION.to_owned(),
            updater_public_key_sha256: sha256_hex(key.trim().as_bytes()),
            manifest_sha256: sha256_hex(&manifest_bytes),
            package_sha256: sha256_hex(&package),
            download_filename: HOSTED_NAME.to_owned(),
            package_path: format!("{directory}/{HOSTED_NAME}"),
        },
        manifest_bytes,
        archived_package: archive.map(|_| package),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_month_ends_at_the_same_utc_time_and_handles_short_months() {
        for (start, end) in [
            ("2023-01-31T12:34:56Z", "2023-02-28T12:34:56Z"),
            ("2024-01-31T12:34:56Z", "2024-02-29T12:34:56Z"),
            ("2024-12-31T23:59:59Z", "2025-01-31T23:59:59Z"),
            ("2024-02-01T01:00:00+03:00", "2024-02-29T22:00:00Z"),
        ] {
            let b = Bridge {
                published_at: start.to_owned(),
                archive: None,
            };
            let end = OffsetDateTime::parse(end, &Rfc3339).unwrap();
            assert!(in_window(&b, end - time::Duration::nanoseconds(1)).unwrap());
            assert!(!in_window(&b, end).unwrap());
            assert!(!in_window(&b, end + time::Duration::seconds(1)).unwrap());
        }
    }
}
