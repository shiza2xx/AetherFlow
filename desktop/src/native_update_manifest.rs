//! Offline integrity gate for a future signed native Windows release feed.
//! This is not a downloader, a trust-key provisioning mechanism, or an installer launcher.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::signature::{ED25519, UnparsedPublicKey};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha512};
use std::io::Read;

const REPO: &str = "shiza2xx/AetherFlow";
const CHANNEL: &str = "rust-windows-x64";
const DOMAIN: &[u8] = b"AetherFlow native Windows update v1\n";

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

#[derive(Debug)]
struct Verified {
    version: Version,
    name: String,
    size: u64,
    sha512: String,
}

fn verify_manifest(bytes: &[u8], installed: &Version, public: &[u8;32]) -> Result<Option<Verified>, &'static str> {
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
    fn verify_payload(&self, source: impl Read) -> Result<(), &'static str> {
        let mut reader = source.take(self.size + 1);
        let mut sha = Sha512::new();
        let size = std::io::copy(&mut reader, &mut sha).map_err(|_| "Cannot read update installer")?;
        if size != self.size || format!("{:x}",sha.finalize()) != self.sha512 {
            return Err("Installer length or SHA-512 differs from signed manifest");
        }
        Ok(())
    }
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
