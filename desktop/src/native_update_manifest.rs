//! Offline integrity gate for a future signed native Windows release feed.
//! This is not a downloader, a trust-key provisioning mechanism, or an installer launcher.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::signature::{ED25519, UnparsedPublicKey};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha512};
use std::{io::{Read, Seek, Write}, path::Path};
use url::Url;

const REPO: &str = "shiza2xx/AetherFlow";
const CHANNEL: &str = "rust-windows-x64";
const DOMAIN: &[u8] = b"AetherFlow native Windows update v1\n";

// No /latest: Electron and Native are distinct release channels.
// A future online client must disable transport-level redirects and ask this
// policy before each hop. The browser or OS never gets an unvalidated URL.
pub(crate) const FEED: &str = "https://github.com/shiza2xx/AetherFlow/releases/download/native-windows-stable/native-update-manifest.json";
pub(crate) const MAX_REDIRECTS: usize = 5;

pub(crate) fn exact_release_url(value: &str) -> Result<Url, &'static str> {
    if value.len() > 16384 || value.contains('\\') || value.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("Malformed release URL");
    }
    let url = Url::parse(value).map_err(|_| "Malformed release URL")?;
    if url.scheme() != "https" || url.host_str().is_none() || url.port().is_some()
        || !url.username().is_empty() || url.password().is_some() || url.fragment().is_some()
    {
        return Err("Release URL must use normal HTTPS without user information");
    }
    Ok(url)
}

pub(crate) fn trusted_release_redirect(start: &Url, previous: &Url, location: &str, hops: usize) -> Result<Url, &'static str> {
    if hops >= MAX_REDIRECTS { return Err("Release redirect limit exceeded"); }
    // Require canonical absolute locations. A signed CDN URL carries its
    // own query, but GitHub repository requests must match the initial path.
    let url = exact_release_url(location)?;
    match url.host_str() {
        Some("github.com") if previous.host_str() == Some("github.com") && url == *start => Ok(url),
        Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
            if url.path().starts_with("/github-production-release-asset") => Ok(url),
        _ => Err("Release redirected outside its trusted destination"),
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all="camelCase")]
struct Manifest {
    schema_version: u8,
    repository: String,
    channel: String,
    version: String,
    asset_name: String,
    size: u64,
    sha512: String,
    signature: String,
}

#[derive(Serialize)]
#[serde(rename_all="camelCase")]
struct Signed<'a> {
    schema_version: u8,
    repository: &'a str,
    channel: &'a str,
    version: &'a str,
    asset_name: &'a str,
    size: u64,
    sha512: &'a str,
}

fn signed_bytes(m: &Manifest) -> Result<Vec<u8>, &'static str> {
    let json = serde_json::to_vec(&Signed {
        schema_version: m.schema_version, repository: &m.repository, channel: &m.channel,
        version: &m.version, asset_name: &m.asset_name, size: m.size, sha512: &m.sha512,
    }).map_err(|_| "Cannot encode signed manifest")?;
    let mut bytes = DOMAIN.to_vec();
    bytes.extend_from_slice(&json);
    Ok(bytes)
}

#[derive(Clone, Debug)]
pub(crate) struct Verified {
    pub(crate) version: Version,
    pub(crate) name: String,
    pub(crate) size: u64,
    sha512: String,
}

pub(crate) fn verify_manifest(bytes: &[u8], installed: &Version, public: &[u8;32]) -> Result<Option<Verified>, &'static str> {
    if bytes.len() > 8192 { return Err("Update manifest exceeds limit"); }
    let m: Manifest = serde_json::from_slice(bytes).map_err(|_| "Update manifest shape is invalid")?;
    if m.schema_version != 1 || m.repository != REPO || m.channel != CHANNEL {
        return Err("Update does not belong to the native Windows feed");
    }
    let version = Version::parse(&m.version).map_err(|_| "Update version is invalid")?;
    if version.to_string() != m.version || !version.pre.is_empty() || !version.build.is_empty()
        || m.asset_name != format!("AetherFlow-Native-{version}-Windows-x64-Setup.exe")
        || !(256*1024..=2*1024*1024*1024).contains(&m.size)
        || m.sha512.len() != 128
        || !m.sha512.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)) {
        return Err("Update installer identity is invalid");
    }
    let signature = STANDARD.decode(&m.signature).map_err(|_| "Update signature is invalid")?;
    if signature.len()!=64 || STANDARD.encode(&signature)!=m.signature {
        return Err("Update signature is invalid");
    }
    UnparsedPublicKey::new(&ED25519, public).verify(&signed_bytes(&m)?, &signature)
        .map_err(|_| "Update signature did not verify")?;
    if version <= *installed { return Ok(None); }
    Ok(Some(Verified {version, name: m.asset_name, size: m.size, sha512: m.sha512}))
}

impl Verified {
    pub(crate) fn asset_url(&self) -> Result<Url, &'static str> {
        exact_release_url(&format!("https://github.com/{REPO}/releases/download/native-v{}/{}", self.version, self.name))
    }

    /// Offline staging only. The caller must pass a private app-owned
    /// directory and a source already scoped to the verified release asset.
    /// No install or process execution happens here.
    pub(crate) fn stage_payload(&self, directory: &Path, source: impl Read) -> Result<(), String> {
        let directory = crate::projects::directory(directory)?;
        let name = Path::new(&self.name);
        if crate::projects::checked(&directory, name)?.is_some() {
            return Err("The staged installer name is already in use.".into());
        }
        let mut temp = tempfile::NamedTempFile::new_in(&directory).map_err(|e| e.to_string())?;
        let size = std::io::copy(&mut source.take(self.size + 1), temp.as_file_mut())
            .map_err(|e| e.to_string())?;
        if size != self.size {
            return Err("Download length differs from the signed size.".into());
        }
        temp.as_file_mut().flush().map_err(|e| e.to_string())?;
        temp.as_file().sync_all().map_err(|e| e.to_string())?;
        temp.as_file_mut().rewind().map_err(|e| e.to_string())?;
        self.verify_payload(temp.as_file_mut())?;
        if crate::projects::directory(&directory)? != directory {
            return Err("The staging directory changed.".into());
        }
        temp.persist_noclobber(directory.join(name)).map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Check the exact file again after staging/reopen. This deliberately does
    /// not return a runnable path: a later Windows launch handoff must hold an
    /// exact no-write/no-delete handle through execution and confirm app save.
    pub(crate) fn recheck_staged(&self, dir: &Path) -> Result<(), String> {
        let dir = crate::projects::directory(dir)?;
        let name = Path::new(&self.name);
        #[cfg(windows)]
        let file = crate::projects::lock_windows_executable(&dir, name)?;
        #[cfg(not(windows))]
        let file = crate::projects::open_regular_member(&dir, name)?;
        self.verify_payload(file).map_err(str::to_owned)
    }

    pub(crate) fn verify_payload(&self, source: impl Read) -> Result<(), &'static str> {
        let mut reader = source.take(self.size + 1);
        let mut sha = Sha512::new();
        let size = std::io::copy(&mut reader, &mut sha).map_err(|_| "Cannot read update installer")?;
        if size != self.size || format!("{:x}",sha.finalize()) != self.sha512 {
            return Err("Installer length or SHA-512 differs from signed manifest");
        }
        Ok(())
    }
}

#[cfg(all(test, windows))]
pub(crate) fn test_offer(payload: &[u8]) -> Verified {
    use ring::signature::{Ed25519KeyPair, KeyPair};
    let key = Ed25519KeyPair::from_seed_unchecked(&[0x55;32]).unwrap();
    let mut m = Manifest {
        schema_version: 1, repository: REPO.into(), channel: CHANNEL.into(),
        version: "0.1.6".into(), asset_name: "AetherFlow-Native-0.1.6-Windows-x64-Setup.exe".into(),
        size: payload.len() as u64, sha512: format!("{:x}",Sha512::digest(payload)), signature: String::new(),
    };
    m.signature=STANDARD.encode(key.sign(&signed_bytes(&m).unwrap()).as_ref());
    verify_manifest(&serde_json::to_vec(&m).unwrap(),&Version::parse("0.1.5").unwrap(),
                    key.public_key().as_ref().try_into().unwrap()).unwrap().unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    fn sample() -> (Vec<u8>, Manifest, Ed25519KeyPair) {
        let payload = vec![0x5a; 256*1024];
        let key = Ed25519KeyPair::from_seed_unchecked(&[0x9a;32]).unwrap();
        let mut manifest = Manifest {
            schema_version: 1, repository: REPO.into(), channel: CHANNEL.into(),
            version: "0.1.6".into(), asset_name: "AetherFlow-Native-0.1.6-Windows-x64-Setup.exe".into(),
            size: payload.len() as u64, sha512: format!("{:x}",Sha512::digest(&payload)),
            signature: String::new(),
        };
        sign(&mut manifest, &key);
        (payload, manifest, key)
    }

    fn sign(manifest: &mut Manifest, key: &Ed25519KeyPair) {
        manifest.signature = STANDARD.encode(key.sign(&signed_bytes(manifest).unwrap()).as_ref());
    }

    fn verify(m: &Manifest, key: &Ed25519KeyPair, installed: &str) -> Result<Option<Verified>, &'static str> {
        verify_manifest(&serde_json::to_vec(m).unwrap(), &Version::parse(installed).unwrap(),
                        key.public_key().as_ref().try_into().unwrap())
    }

    #[test]
    fn exact_newer_installer_requires_both_signature_and_payload() {
        let (mut payload, m, key) = sample();
        let v = verify(&m, &key, "0.1.5").unwrap().unwrap();
        assert_eq!(v.version, Version::parse("0.1.6").unwrap());
        assert_eq!(v.name, m.asset_name);
        assert_eq!(v.verify_payload(payload.as_slice()), Ok(()));
        assert!(v.verify_payload(&payload[..payload.len()-1]).is_err());
        payload[0] ^= 1;
        assert!(v.verify_payload(payload.as_slice()).is_err());
        payload[0] ^= 1;
        payload.push(0x5a);
        assert!(v.verify_payload(payload.as_slice()).is_err());
    }

    #[test]
    #[ignore = "requires an ephemeral Node signer fixture generated by CI"]
    fn accepts_manifest_generated_by_native_release_tool() {
        let root = std::path::PathBuf::from(std::env::var_os("AETHERFLOW_NATIVE_RELEASE_FIXTURE").unwrap());
        let public: [u8;32] = std::fs::read(root.join("public-key.bin")).unwrap().try_into().unwrap();
        let manifest = std::fs::read(root.join("native-update-manifest.json")).unwrap();
        let update = verify_manifest(&manifest, &Version::parse("0.1.5").unwrap(), &public).unwrap().unwrap();
        assert_eq!(update.version, Version::parse("0.1.6").unwrap());
        let file = std::fs::File::open(root.join(&update.name)).unwrap();
        assert_eq!(update.verify_payload(file),Ok(()));
    }

    #[test]
    fn release_redirect_cannot_select_an_electron_or_external_installer() {
        let (_, m, key)=sample();
        let update=verify(&m,&key,"0.1.5").unwrap().unwrap();
        let feed=exact_release_url(FEED).unwrap();
        let start=update.asset_url().unwrap();
        assert_ne!(feed,start);
        assert!(start.path().ends_with("/native-v0.1.6/AetherFlow-Native-0.1.6-Windows-x64-Setup.exe"));
        let cdn="https://release-assets.githubusercontent.com/github-production-release-asset/10/20?sig=signed";
        assert!(trusted_release_redirect(&start,&start,cdn,0).is_ok());
        assert!(trusted_release_redirect(&start,&start,cdn,MAX_REDIRECTS).is_err());
        let hop=exact_release_url(cdn).unwrap();
        assert!(trusted_release_redirect(&start,&hop,start.as_str(),1).is_err());
        for rejected in [
            "https://github.com/shiza2xx/AetherFlow/releases/download/v0.1.6/AetherFlow-Setup-0.1.6.exe",
            "https://github.com/shiza2xx/AetherFlow/releases/latest/download/update-manifest.json",
            "http://release-assets.githubusercontent.com/github-production-release-asset/fake",
            "https://release-assets.githubusercontent.com.evil.example/github-production-release-asset/fake",
            "https://x@release-assets.githubusercontent.com/github-production-release-asset/fake",
            "https://release-assets.githubusercontent.com:8443/github-production-release-asset/fake",
            "https://objects.githubusercontent.com/other/file",
            "file:///C:/Windows/System32/cmd.exe",
        ] {
            assert!(trusted_release_redirect(&start,&start,rejected,0).is_err(),"{rejected}");
        }
    }

    #[test]
    fn staged_bytes_are_exact_and_never_overwrite_an_existing_file() {
        let (payload, m, key) = sample();
        let v = verify(&m, &key, "0.1.5").unwrap().unwrap();
        let sandbox = tempfile::tempdir().unwrap();
        let dir = sandbox.path();
        let staged = dir.join(&m.asset_name);
        let mut corrupt = payload.clone();
        corrupt[0] ^= 1;
        assert!(v.stage_payload(dir, corrupt.as_slice()).is_err());
        assert!(!staged.exists());
        assert!(v.stage_payload(dir, &payload[..payload.len()-1]).is_err());
        assert!(std::fs::read_dir(dir).unwrap().next().is_none());
        assert!(v.stage_payload(dir, payload.as_slice()).is_ok());
        assert_eq!(v.recheck_staged(dir), Ok(()));
        assert!(v.stage_payload(dir, payload.as_slice()).is_err());
        assert_eq!(std::fs::read(&staged).unwrap(), payload);
        std::fs::write(&staged, &corrupt).unwrap();
        assert!(v.recheck_staged(dir).is_err());
        assert!(v.stage_payload(dir, payload.as_slice()).is_err());
        assert_eq!(std::fs::read(staged).unwrap(), corrupt);
    }

    #[test]
    fn rejects_tampering_untrusted_key_wrong_channel_and_alias() {
        let (_, m, key) = sample();
        assert!(verify(&m,&key,"0.1.6").unwrap().is_none());
        assert!(verify(&m,&key,"0.2.0").unwrap().is_none());
        let other = Ed25519KeyPair::from_seed_unchecked(&[0x3c;32]).unwrap();
        assert!(verify(&m,&other,"0.1.5").is_err());
        let mut tampered=m.clone();
        tampered.size+=1;
        assert!(verify(&tampered,&key,"0.1.5").is_err());
        tampered=m.clone();
        tampered.channel="electron-windows-x64".into();
        sign(&mut tampered,&key);
        assert!(verify(&tampered,&key,"0.1.5").is_err());
        tampered=m.clone();
        tampered.asset_name="AetherFlow-Setup-0.1.6.exe".into();
        sign(&mut tampered,&key);
        assert!(verify(&tampered,&key,"0.1.5").is_err());
        let duplicate = format!("{{\"size\":1,{}", &serde_json::to_string(&m).unwrap()[1..]);
        assert!(verify_manifest(duplicate.as_bytes(), &Version::parse("0.1.5").unwrap(),
                               key.public_key().as_ref().try_into().unwrap()).is_err());
    }
}
