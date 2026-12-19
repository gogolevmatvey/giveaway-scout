//! Interactive host tool. Never link secret-key support into Scout or its release verifier.
use base64::{Engine, engine::general_purpose::STANDARD};
use minisign::{KeyAlgorithm, KeyPair, PublicKey, SecretKey};
use std::{
    env, fs,
    io::{IsTerminal, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    time::{SystemTime, UNIX_EPOCH},
};
use zeroize::Zeroizing;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = fs::File::create_new(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn password(prompt: &str) -> Result<Zeroizing<String>> {
    if !std::io::stdin().is_terminal() {
        return Err("Use an interactive console for signing".into());
    }
    let input = Zeroizing::new(rpassword::prompt_password(prompt)?);
    if input.trim().is_empty() {
        return Err("An empty password is not permitted".into());
    }
    Ok(input)
}

fn public_text(pk: &PublicKey) -> Result<String> {
    if pk.algorithm() != KeyAlgorithm::SlhDsa {
        return Err("Expected SLH-DSA key".into());
    }
    Ok(STANDARD.encode(pk.to_box()?.into_string()))
}

fn initialize(directory: &Path) -> Result<()> {
    fs::create_dir_all(directory)?;
    let secret = directory.join("updater-slh-dsa.key");
    let backup = directory.join("updater-slh-dsa.backup.key");
    let public = directory.join("updater-slh-dsa.pub");
    for file in [&secret, &public, &backup] {
        if file.try_exists()? {
            return Err("Refusing to overwrite an existing signing key".into());
        }
    }
    let pass = password("New SLH-DSA key password: ")?;
    if pass != password("Confirm SLH-DSA key password: ")? {
        return Err("The passwords differ".into());
    }
    let pair = KeyPair::generate_encrypted_keypair(KeyAlgorithm::SlhDsa, Some(pass.to_string()))?;
    if !pair.sk.is_encrypted() {
        return Err("Expected an encrypted signing key".into());
    }
    let encrypted = pair.sk.to_box(None)?.to_bytes();
    write_new(&secret, &encrypted)?;
    write_new(&backup, &encrypted)?;
    let restored = SecretKey::from_file(&backup, Some(pass.to_string()))?;
    if PublicKey::from_secret_key(&restored)? != pair.pk || fs::read(&secret)? != encrypted {
        return Err("Key backup validation failed".into());
    }
    write_new(&public, public_text(&pair.pk)?.as_bytes())?;
    println!("Encrypted key and backup verified. Store the encrypted backup separately.");
    Ok(())
}

fn sign_package(
    pk: &PublicKey,
    sk: &SecretKey,
    target: &str,
    version: &str,
    package: &Path,
) -> Result<String> {
    let parsed = semver::Version::parse(version)?;
    if parsed.to_string() != version || pk.algorithm() != KeyAlgorithm::SlhDsa {
        return Err("Expected a canonical version and SLH-DSA key".into());
    }
    let name = package
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("Invalid package name")?;
    let suffix = match target {
        "windows-x86_64" => "_x64-setup.exe",
        "windows-aarch64" => "_arm64-setup.exe",
        "linux-x86_64" | "linux-aarch64" => ".AppImage",
        "darwin-aarch64" => ".app.tar.gz",
        _ => return Err("Unsupported platform".into()),
    };
    if !name.ends_with(suffix)
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || " ._-".contains(c))
        || (target == "windows-x86_64" && name != format!("Giveaway Scout_{version}{suffix}"))
        || !fs::symlink_metadata(package)?.is_file()
    {
        return Err("Unexpected package filename or type".into());
    }
    let file = fs::File::open(package)?;
    if !(1..=256 * 1024 * 1024).contains(&file.metadata()?.len()) {
        return Err("Unexpected package size".into());
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let comment = format!(
        "timestamp:{now}\tfile:{name}\tversion:{version}\ttarget:{target}\tproduct:giveaway-scout"
    );
    let signature = minisign::sign(Some(pk), sk, file, Some(&comment), None)?;
    let encoded = STANDARD.encode(signature.into_string());
    if encoded.len() > 16384 {
        return Err("Signature exceeds the updater limit".into());
    }
    Ok(encoded)
}

fn run() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let root = PathBuf::from(env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA is missing")?);
    if !root.is_absolute() {
        return Err("Absolute LOCALAPPDATA path required".into());
    }
    let directory = root.join("GiveawayScoutSigning");
    match args.as_slice() {
        [cmd] if cmd == "init" => initialize(&directory),
        [cmd, target, version, path] if cmd == "sign" => {
            let pass = password("SLH-DSA key password: ")?;
            let sk = SecretKey::from_file(
                directory.join("updater-slh-dsa.key"),
                Some(pass.to_string()),
            )?;
            let pk = PublicKey::from_secret_key(&sk)?;
            if public_text(&pk)?
                != fs::read_to_string(directory.join("updater-slh-dsa.pub"))?.trim()
            {
                return Err("Public key mismatch".into());
            }
            let signature = sign_package(&pk, &sk, target, version, Path::new(path))?;
            write_new(
                Path::new(&format!("{path}.slh-dsa.sig")),
                signature.as_bytes(),
            )
        }
        _ => Err("Usage: giveaway-scout-signer init | sign TARGET VERSION PACKAGE".into()),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Signing operation failed: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signs_for_the_updater_and_never_overwrites() {
        let tmp = tempfile::tempdir().unwrap();
        let package = tmp.path().join("Giveaway Scout_1.5.0_x64-setup.exe");
        write_new(&package, b"fixture").unwrap();
        assert!(write_new(&package, b"other").is_err());
        let keys = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::SlhDsa).unwrap();
        let sig = sign_package(&keys.pk, &keys.sk, "windows-x86_64", "1.5.0", &package).unwrap();
        let decode = |s| String::from_utf8(STANDARD.decode(s).unwrap()).unwrap();
        let pk =
            minisign_verify::PublicKey::decode(&decode(public_text(&keys.pk).unwrap())).unwrap();
        let sig = minisign_verify::Signature::decode(&decode(sig)).unwrap();
        pk.verify(b"fixture", &sig, false).unwrap();
        assert!(pk.verify(b"other", &sig, false).is_err());
        assert!(sig.trusted_comment().ends_with("\tfile:Giveaway Scout_1.5.0_x64-setup.exe\tversion:1.5.0\ttarget:windows-x86_64\tproduct:giveaway-scout"));
        assert!(sign_package(&keys.pk, &keys.sk, "windows-x86_64", "1.5.1", &package).is_err());
        assert!(sign_package(&keys.pk, &keys.sk, "linux-x86_64", "1.5.0", &package).is_err());
        let legacy = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap();
        assert!(sign_package(&legacy.pk, &legacy.sk, "windows-x86_64", "1.5.0", &package).is_err());
    }
}
