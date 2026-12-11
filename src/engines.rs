//! Our UtterPipe engines, installed from Settings (design.md §9;
//! security-model.md §9.1).
//!
//! The browser only names an engine. Which versions exist, where they're
//! downloaded from and what they must hash to are built into Agent Speak
//! ([`MANIFEST`]); a download that doesn't match is deleted and never run.
//! An engine verifies its own models' hashes, so this pins the whole chain.
//!
//! Layout, inside the data directory (`0700`):
//!
//! ```text
//! engines/<slug>/<version>/utterpipe-<slug>   one directory per version
//! engines/<slug>/current                      the version in use
//! ```
//!
//! A new version is checked (started, and its protocol confirmed) before
//! `current` switches to it; the old one is kept until then.

use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::Duration,
};

use sha2::{Digest, Sha256};

use crate::provider::{Client, SessionKind};

/// Where release archives are downloaded from.
const RELEASES: &str = "https://github.com";
/// The UtterPipe protocol major the engines must speak.
const PROTOCOL_MAJOR: u64 = 2;
const CURRENT: &str = "current";

/// One engine and the version of it this Agent Speak installs.
#[derive(Debug)]
pub struct EngineRelease {
    /// `utterpipe-<slug>`: the executable, the repository and the provider
    /// slug in a profile.
    pub slug: &'static str,
    pub name: &'static str,
    pub version: &'static str,
    /// One archive per platform it's built for.
    pub assets: &'static [Asset],
}

/// A release archive: `utterpipe-<slug>-v<version>-<target>.tar.gz`
/// (`.zip` on Windows).
#[derive(Debug)]
pub struct Asset {
    pub target: &'static str,
    pub sha256: &'static str,
    pub size: u64,
}

/// The engines Agent Speak can install. Updating a version or a hash means
/// a new Agent Speak release (security-model.md §9.1).
pub const MANIFEST: &[EngineRelease] = &[
    EngineRelease {
        slug: "espeak-ng",
        name: "eSpeak NG",
        version: "0.2.0",
        assets: &[],
    },
    EngineRelease {
        slug: "pocket-tts",
        name: "Pocket TTS",
        version: "0.3.0",
        assets: &[],
    },
    EngineRelease {
        slug: "openai-http",
        name: "OpenAI-compatible",
        version: "0.2.0",
        assets: &[],
    },
];

/// The platform release archives are built for, if engines are built for it.
pub const TARGET: Option<&str> = if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    Some("x86_64-unknown-linux-gnu")
} else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    Some("aarch64-apple-darwin")
} else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
    Some("x86_64-apple-darwin")
} else if cfg!(all(windows, target_arch = "x86_64")) {
    Some("x86_64-pc-windows-msvc")
} else {
    None
};

pub fn release(slug: &str) -> Option<&'static EngineRelease> {
    MANIFEST.iter().find(|release| release.slug == slug)
}

impl EngineRelease {
    /// This platform's archive, if there is one.
    pub fn asset(&self) -> Option<&'static Asset> {
        let target = TARGET?;
        self.assets.iter().find(|asset| asset.target == target)
    }

    fn archive_name(&self, asset: &Asset) -> String {
        let extension = if asset.target.contains("windows") {
            "zip"
        } else {
            "tar.gz"
        };
        format!(
            "utterpipe-{}-v{}-{}.{extension}",
            self.slug, self.version, asset.target
        )
    }
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("no engine `{0}`")]
    Unknown(String),
    #[error("{0} isn't built for this platform")]
    NotForThisPlatform(&'static str),
    #[error("download failed: {0}")]
    Download(String),
    #[error("the download didn't match the hash Agent Speak expects, so it was deleted")]
    Mismatch,
    #[error("the archive couldn't be unpacked: {0}")]
    Archive(String),
    #[error("the engine didn't start: {0}")]
    Check(String),
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Download progress: bytes so far, of the archive's size.
pub type Progress<'a> = &'a dyn Fn(u64, u64);

static INSTALLED: OnceLock<Engines> = OnceLock::new();

/// Use engines installed in this data directory (web mode). Installed
/// engines take precedence over ones found beside Agent Speak or on PATH.
pub fn use_data_dir(data_dir: &Path) -> &'static Engines {
    INSTALLED.get_or_init(|| Engines::new(data_dir))
}

/// The installed engines, once [`use_data_dir`] has been called.
pub fn installed() -> Option<&'static Engines> {
    INSTALLED.get()
}

/// Engines installed in a data directory.
#[derive(Clone, Debug)]
pub struct Engines {
    root: PathBuf,
    releases: Arc<str>,
}

impl Engines {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            root: data_dir.join("engines"),
            releases: RELEASES.into(),
        }
    }

    #[cfg(test)]
    fn from(data_dir: &Path, releases: &str) -> Self {
        Self {
            root: data_dir.join("engines"),
            releases: releases.into(),
        }
    }

    /// The installed version of an engine, if any.
    pub fn version(&self, slug: &str) -> Option<String> {
        let version = fs::read_to_string(self.root.join(slug).join(CURRENT)).ok()?;
        let version = version.trim();
        self.executable_in(slug, version)
            .is_file()
            .then(|| version.to_owned())
    }

    /// The installed engine's executable, if any.
    pub fn executable(&self, slug: &str) -> Option<PathBuf> {
        let version = self.version(slug)?;
        Some(self.executable_in(slug, &version))
    }

    fn executable_in(&self, slug: &str, version: &str) -> PathBuf {
        let file = if cfg!(windows) {
            format!("utterpipe-{slug}.exe")
        } else {
            format!("utterpipe-{slug}")
        };
        self.root.join(slug).join(version).join(file)
    }

    /// Install (or update to) the manifest's version of an engine.
    pub fn install(&self, slug: &str, progress: Progress<'_>) -> Result<(), EngineError> {
        let release = release(slug).ok_or_else(|| EngineError::Unknown(slug.to_owned()))?;
        self.install_release(release, progress)
    }

    fn install_release(
        &self,
        release: &EngineRelease,
        progress: Progress<'_>,
    ) -> Result<(), EngineError> {
        let asset = release
            .asset()
            .ok_or(EngineError::NotForThisPlatform(release.name))?;
        let home = self.root.join(release.slug);
        fs::create_dir_all(&home)?;
        let name = release.archive_name(asset);
        let url = format!(
            "{}/4piu/utterpipe-{}/releases/download/v{}/{name}",
            self.releases, release.slug, release.version
        );
        let archive = home.join(format!(".download-{}", release.version));
        let staging = home.join(format!(".staging-{}", release.version));
        let installed = home.join(release.version);
        let result = (|| {
            download(&url, &archive, asset, progress)?;
            remove_dir(&staging)?;
            unpack(&archive, &staging, asset.target.contains("windows"))?;
            // Archives hold one top directory, named like the archive.
            let top = name
                .trim_end_matches(".tar.gz")
                .trim_end_matches(".zip")
                .to_owned();
            let unpacked = staging.join(&top);
            if !unpacked.is_dir() {
                return Err(EngineError::Archive(format!("no `{top}` directory")));
            }
            if self.version(release.slug).as_deref() != Some(release.version) {
                remove_dir(&installed)?;
            }
            if !installed.exists() {
                fs::rename(&unpacked, &installed)?;
            }
            check(
                &self.executable_in(release.slug, release.version),
                release.slug,
            )
        })();
        let _ = fs::remove_file(&archive);
        let _ = remove_dir(&staging);
        if let Err(error) = result {
            if self.version(release.slug).as_deref() != Some(release.version) {
                let _ = remove_dir(&installed);
            }
            return Err(error);
        }
        // Switch, then drop the versions no longer in use.
        let pointer = home.join(format!(".{CURRENT}"));
        fs::write(&pointer, release.version)?;
        fs::rename(&pointer, home.join(CURRENT))?;
        for entry in fs::read_dir(&home)? {
            let entry = entry?;
            let file_name = entry.file_name();
            if entry.file_type()?.is_dir() && file_name != release.version {
                let _ = remove_dir(&entry.path());
            }
        }
        Ok(())
    }

    /// Remove an installed engine (its models stay with the engine's own
    /// data until removed there).
    pub fn remove(&self, slug: &str) -> Result<(), EngineError> {
        if release(slug).is_none() {
            return Err(EngineError::Unknown(slug.to_owned()));
        }
        remove_dir(&self.root.join(slug))?;
        Ok(())
    }
}

fn remove_dir(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Download to `to`, refusing anything larger than expected, and keep it
/// only if its SHA-256 matches.
fn download(
    url: &str,
    to: &Path,
    asset: &Asset,
    progress: Progress<'_>,
) -> Result<(), EngineError> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_body(Some(Duration::from_secs(600)))
        .tls_config(
            // The system's trust store; the hash, not TLS, vouches for
            // the file.
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .unversioned_rustls_crypto_provider(provider)
                .build(),
        )
        .build()
        .new_agent();
    let mut response = agent
        .get(url)
        .call()
        .map_err(|error| EngineError::Download(error.to_string()))?;
    let mut body = response
        .body_mut()
        .with_config()
        .limit(asset.size + 1)
        .reader();
    let mut file = fs::File::create(to)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    let mut total = 0;
    loop {
        let read = body
            .read(&mut buffer)
            .map_err(|error| EngineError::Download(error.to_string()))?;
        if read == 0 {
            break;
        }
        total += read as u64;
        if total > asset.size {
            drop(file);
            let _ = fs::remove_file(to);
            return Err(EngineError::Mismatch);
        }
        hasher.update(&buffer[..read]);
        file.write_all(&buffer[..read])?;
        progress(total, asset.size);
    }
    file.sync_all()?;
    drop(file);
    let digest: String = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if total != asset.size || !digest.eq_ignore_ascii_case(asset.sha256) {
        let _ = fs::remove_file(to);
        return Err(EngineError::Mismatch);
    }
    Ok(())
}

/// Unpack inside `into`; entries that would land outside it are refused.
fn unpack(archive: &Path, into: &Path, zip: bool) -> Result<(), EngineError> {
    fs::create_dir_all(into)?;
    let file = fs::File::open(archive)?;
    if zip {
        let mut zip =
            zip::ZipArchive::new(file).map_err(|error| EngineError::Archive(error.to_string()))?;
        zip.extract(into)
            .map_err(|error| EngineError::Archive(error.to_string()))?;
        return Ok(());
    }
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    tar.set_preserve_permissions(false);
    for entry in tar
        .entries()
        .map_err(|error| EngineError::Archive(error.to_string()))?
    {
        let mut entry = entry.map_err(|error| EngineError::Archive(error.to_string()))?;
        let kind = entry.header().entry_type();
        if !(kind.is_file() || kind.is_dir()) {
            return Err(EngineError::Archive("only files and directories".into()));
        }
        let executable = entry.header().mode().is_ok_and(|mode| mode & 0o111 != 0);
        if !entry
            .unpack_in(into)
            .map_err(|error| EngineError::Archive(error.to_string()))?
        {
            return Err(EngineError::Archive("an entry outside the archive".into()));
        }
        #[cfg(unix)]
        if kind.is_file() {
            use std::os::unix::fs::PermissionsExt;
            let path = into.join(
                entry
                    .path()
                    .map_err(|error| EngineError::Archive(error.to_string()))?,
            );
            let mode = if executable { 0o700 } else { 0o600 };
            fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
        }
        #[cfg(not(unix))]
        let _ = executable;
    }
    Ok(())
}

/// Start the engine and confirm it speaks the protocol this Agent Speak
/// does.
fn check(executable: &Path, slug: &str) -> Result<(), EngineError> {
    let client = Client::spawn(executable, slug, SessionKind::Inspect, &[])
        .map_err(|error| EngineError::Check(error.to_string()))?;
    let major = client.info.protocol_version;
    let _ = client.shutdown();
    if major != PROTOCOL_MAJOR {
        return Err(EngineError::Check(format!(
            "it speaks UtterPipe protocol {major}, not {PROTOCOL_MAJOR}"
        )));
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use std::{
        collections::HashMap,
        io::{BufRead, BufReader},
        net::TcpListener,
        thread,
    };

    use super::*;

    const TARGET_FOR_TESTS: &str = "x86_64-unknown-linux-gnu";

    fn python() -> Option<&'static str> {
        [
            "/usr/bin/python3",
            "/usr/local/bin/python3",
            "/opt/homebrew/bin/python3",
        ]
        .into_iter()
        .find(|path| Path::new(path).is_file())
    }

    /// An engine that answers the handshake with a protocol major.
    fn fake_engine(interpreter: &str, major: u64) -> String {
        format!(
            r#"#!{interpreter}
import json, struct, sys
def read_frame(hello=False):
    header = sys.stdin.buffer.read(12 if hello else 16)
    if not header: return None
    size = struct.unpack('>I', header[-4:])[0]
    return json.loads(sys.stdin.buffer.read(size))
def write(value, hello=False):
    payload = json.dumps(value, separators=(',', ':')).encode()
    if hello:
        sys.stdout.buffer.write(b'UTP1' + bytes([1,0,0,0]) + struct.pack('>I', len(payload)) + payload)
    else:
        sys.stdout.buffer.write(b'UTP2' + bytes([1,0,0,0]) + struct.pack('>II', 0, len(payload)) + payload)
    sys.stdout.buffer.flush()
hello = read_frame(True)
schema = {{'$schema':'https://json-schema.org/draft/2020-12/schema','type':'object','additionalProperties':False,'properties':{{}}}}
write({{'kind':'response','id':hello['id'],'result':{{'protocol':'utterpipe.tts','version':{major},'framing':'UTP2','max_slots':{{'synthesis':1}},'provider':{{'slug':'fake','name':'Fake','vendor':'Tests','version':'0.1.0'}},'capabilities':['synthesis'],'audio_deliveries':[{{'mode':'complete','format':'audio/wav;codec=pcm_s16le'}}],'utterance_schema_profile':'utterpipe.utterance-options/1','provider_options_schema':schema,'management_options_schema':schema,'catalogs':[],'import_kinds':[]}}}}, True)
shutdown = read_frame()
if shutdown: write({{'kind':'response','id':shutdown['id'],'result':{{'accepted':True}}}})
"#
        )
    }

    /// A release archive laid out as ours are.
    fn archive(slug: &str, version: &str, engine: &str) -> Vec<u8> {
        let top = format!("utterpipe-{slug}-v{version}-{TARGET_FOR_TESTS}");
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        for (name, body, mode) in [
            (format!("utterpipe-{slug}"), engine, 0o755),
            ("LICENSE".to_owned(), "test", 0o644),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_mode(mode);
            header.set_cksum();
            builder
                .append_data(&mut header, format!("{top}/{name}"), body.as_bytes())
                .unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap()
    }

    fn sha256(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    /// Serves files by path, like a release host; returns its base URL.
    fn host(files: HashMap<String, Vec<u8>>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut line = String::new();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                reader.read_line(&mut line).unwrap();
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    if header.trim().is_empty() {
                        break;
                    }
                }
                let path = line.split_whitespace().nth(1).unwrap_or_default();
                match files.get(path) {
                    Some(body) => {
                        write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                        .unwrap();
                        stream.write_all(body).unwrap();
                    }
                    None => {
                        let _ = stream.write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                }
            }
        });
        base
    }

    fn release_of(slug: &'static str, version: &'static str, bytes: &[u8]) -> EngineRelease {
        EngineRelease {
            slug,
            name: "Fake",
            version,
            assets: Box::leak(Box::new([Asset {
                target: TARGET_FOR_TESTS,
                sha256: Box::leak(sha256(bytes).into_boxed_str()),
                size: bytes.len() as u64,
            }])),
        }
    }

    fn path_of(slug: &str, version: &str) -> String {
        format!(
            "/4piu/utterpipe-{slug}/releases/download/v{version}/utterpipe-{slug}-v{version}-{TARGET_FOR_TESTS}.tar.gz"
        )
    }

    /// security-model.md §9.1: a download is used only if it matches the
    /// hash built in, and only after the engine starts and speaks our
    /// protocol; until then the version in use stays in use.
    #[test]
    fn an_engine_is_installed_only_when_its_download_matches_and_it_starts() {
        if TARGET != Some(TARGET_FOR_TESTS) {
            return;
        }
        let Some(python) = python() else { return };
        let good_one = archive("fake", "1.0.0", &fake_engine(python, 2));
        let good_two = archive("fake", "2.0.0", &fake_engine(python, 2));
        let old_protocol = archive("fake", "3.0.0", &fake_engine(python, 1));
        let mut files = HashMap::new();
        files.insert(path_of("fake", "1.0.0"), good_one.clone());
        files.insert(path_of("fake", "2.0.0"), good_two.clone());
        files.insert(path_of("fake", "3.0.0"), old_protocol.clone());
        // Served bytes that differ from what the manifest pins.
        files.insert(path_of("fake", "4.0.0"), good_one.clone());
        let base = host(files);
        let data = tempfile::tempdir().unwrap();
        let engines = Engines::from(data.path(), &base);
        let quiet = |_: u64, _: u64| {};

        // Installed, in use, and run from the data directory.
        engines
            .install_release(&release_of("fake", "1.0.0", &good_one), &quiet)
            .unwrap();
        assert_eq!(engines.version("fake").as_deref(), Some("1.0.0"));
        let executable = engines.executable("fake").unwrap();
        assert!(executable.starts_with(data.path().join("engines/fake/1.0.0")));

        // A mismatching download is deleted; 1.0.0 stays in use.
        let tampered = release_of("fake", "4.0.0", b"what the manifest pins");
        assert!(matches!(
            engines.install_release(&tampered, &quiet),
            Err(EngineError::Mismatch)
        ));
        // An engine that doesn't speak our protocol isn't switched to.
        assert!(matches!(
            engines.install_release(&release_of("fake", "3.0.0", &old_protocol), &quiet),
            Err(EngineError::Check(_))
        ));
        assert_eq!(engines.version("fake").as_deref(), Some("1.0.0"));
        let mut left: Vec<String> = fs::read_dir(data.path().join("engines/fake"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["1.0.0", "current"], "nothing else left behind");

        // An update switches over and drops the old version.
        let seen = std::cell::Cell::new(0);
        engines
            .install_release(&release_of("fake", "2.0.0", &good_two), &|done, total| {
                assert!(done <= total);
                seen.set(done);
            })
            .unwrap();
        assert_eq!(seen.get(), good_two.len() as u64);
        assert_eq!(engines.version("fake").as_deref(), Some("2.0.0"));
        assert!(!data.path().join("engines/fake/1.0.0").exists());

        // Removing it leaves nothing.
        fs::create_dir_all(data.path().join("engines/espeak-ng/0.2.0")).unwrap();
        engines.remove("espeak-ng").unwrap();
        assert!(!data.path().join("engines/espeak-ng").exists());
        assert!(matches!(
            engines.remove("../fake"),
            Err(EngineError::Unknown(_))
        ));
    }
}
