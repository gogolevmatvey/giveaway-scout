//! The CLI build script and both installed clients enforce the same channel.
use base64::{Engine, engine::general_purpose::STANDARD};
use minisign_verify::PublicKey;

pub const MANIFEST_URL: &str =
    "https://github.com/gogolevmatvey/giveaway-scout/releases/latest/download/latest-v2.json";

/// Minisign's public key record contains algorithm, key ID and public key.
/// The generic decoder accepts Ed25519 too, so require the SL tag explicitly.
pub fn parse_public_key(encoded: &str) -> Result<PublicKey, String> {
    let invalid = || "Expected a Minisign SLH-DSA update public key".to_owned();
    if encoded.len() > 4096 {
        return Err(invalid());
    }
    let bytes = STANDARD.decode(encoded).map_err(|_| invalid())?;
    let text = std::str::from_utf8(&bytes).map_err(|_| invalid())?;
    let mut lines = text.lines();
    if !lines
        .next()
        .is_some_and(|s| s.starts_with("untrusted comment: "))
    {
        return Err(invalid());
    }
    let record = STANDARD
        .decode(lines.next().ok_or_else(invalid)?)
        .map_err(|_| invalid())?;
    if record.len() != 42 || !record.starts_with(b"SL") || lines.next().is_some() {
        return Err(invalid());
    }
    PublicKey::decode(text).map_err(|_| invalid())
}
