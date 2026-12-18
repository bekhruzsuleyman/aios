//! Get Firefox at runtime, inside Alethic OS.
//!
//! The image ships without a browser. The first time an app or a search
//! needs one, the session launcher calls [`install_firefox`]:
//!
//! ```text
//! product-details  ──►  version v        (latest stable, digits and dots only)
//! archive/v/SHA512SUMS ──►  expected hash of linux-x86_64/en-US/firefox-v.tar.xz
//! archive/v/…tar.xz    ──►  stream to disk, SHA-512 on the fly, progress
//! hash == expected ?   ──►  unpack into  apps/.staging-v/  (paths checked)
//!                       ──►  rename to   apps/firefox-v/   and write apps/firefox.current
//! ```
//!
//! Versions live side by side (`firefox-<v>/`), so an update never pulls
//! files out from under a Firefox that is running. Both downloads are over
//! HTTPS from Mozilla's own hosts; the tarball must match the SHA-512 that
//! Mozilla lists for it, or nothing is installed.

use serde::Deserialize;
use sha2::{Digest, Sha512};
use std::io::Write;
use std::path::{Component, Path, PathBuf};

/// Where the version and the files come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    /// JSON with `LATEST_FIREFOX_VERSION`.
    pub versions_url: String,
    /// Base of `<v>/SHA512SUMS` and `<v>/linux-x86_64/en-US/firefox-<v>.tar.xz`.
    pub releases_url: String,
}

impl Default for Source {
    fn default() -> Source {
        Source {
            versions_url: "https://product-details.mozilla.org/1.0/firefox_versions.json".into(),
            releases_url: "https://archive.mozilla.org/pub/firefox/releases".into(),
        }
    }
}

impl Source {
    /// `/etc/aios/firefox-source` (read-only root, so only the image can
    /// set it; the test image points it at the test host) or Mozilla.
    pub fn from_system() -> Source {
        let Ok(text) = std::fs::read_to_string("/etc/aios/firefox-source") else {
            return Source::default();
        };
        let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
        match (lines.next(), lines.next()) {
            (Some(v), Some(r)) => Source {
                versions_url: v.to_string(),
                releases_url: r.trim_end_matches('/').to_string(),
            },
            _ => Source::default(),
        }
    }
}

/// What the user sees while it runs.
#[derive(Debug, Clone, PartialEq)]
pub enum Progress {
    Checking,
    Downloading { done: u64, total: Option<u64> },
    Verifying,
    Unpacking,
}

impl Progress {
    pub fn text(&self) -> String {
        const MB: f64 = 1024.0 * 1024.0;
        match self {
            Progress::Checking => "Getting Firefox: checking the newest version".into(),
            Progress::Downloading {
                done,
                total: Some(t),
            } if *t > 0 => format!(
                "Getting Firefox: {:.0} of {:.0} MB ({}%)",
                *done as f64 / MB,
                *t as f64 / MB,
                done * 100 / t
            ),
            Progress::Downloading { done, .. } => {
                format!("Getting Firefox: {:.0} MB", *done as f64 / MB)
            }
            Progress::Verifying => "Getting Firefox: checking the download".into(),
            Progress::Unpacking => "Getting Firefox: unpacking".into(),
        }
    }
}

/// The largest download accepted (Firefox is about 80 MB packed).
const MAX_DOWNLOAD: u64 = 400 * 1024 * 1024;
/// The largest SHA512SUMS accepted (one release lists every locale).
const MAX_SUMS: usize = 16 * 1024 * 1024;

/// The installed Firefox program, if any: `apps/firefox-<v>/firefox`.
pub fn installed_firefox(apps: &Path) -> Option<PathBuf> {
    let v = std::fs::read_to_string(apps.join("firefox.current")).ok()?;
    let v = v.trim();
    if !valid_version(v) {
        return None;
    }
    let dir = apps.join(format!("firefox-{v}"));
    dir.join("firefox").is_file().then_some(dir)
}

/// A release version: digits and dots, nothing else ("146.0.1").
pub fn valid_version(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 32
        && v.split('.').count() <= 4
        && v.split('.')
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// The tarball's path under the release folder.
pub fn tarball_path(v: &str) -> String {
    format!("linux-x86_64/en-US/firefox-{v}.tar.xz")
}

/// The expected SHA-512 (lowercase hex) of `name` in a SHA512SUMS file.
pub fn expected_hash(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let (hash, file) = l.split_once(char::is_whitespace)?;
        let file = file.trim_start().trim_start_matches('*');
        (file == name && hash.len() == 128 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| hash.to_ascii_lowercase())
    })
}

#[derive(Deserialize)]
struct Versions {
    #[serde(rename = "LATEST_FIREFOX_VERSION")]
    latest: String,
}

/// Download, check and unpack the newest Firefox into `apps`. Returns the
/// folder that holds the `firefox` program. If that version is already
/// there, nothing is downloaded.
pub async fn install_firefox(
    http: &reqwest::Client,
    src: &Source,
    apps: &Path,
    progress: impl Fn(Progress),
) -> Result<PathBuf, String> {
    progress(Progress::Checking);
    let v: Versions = http
        .get(&src.versions_url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("cannot reach Mozilla: {e}"))?
        .json()
        .await
        .map_err(|e| format!("Mozilla's version list: {e}"))?;
    let v = v.latest.trim().to_string();
    if !valid_version(&v) {
        return Err(format!("Mozilla named an odd version: {v:?}"));
    }
    std::fs::create_dir_all(apps).map_err(|e| format!("{}: {e}", apps.display()))?;
    let dir = apps.join(format!("firefox-{v}"));
    if dir.join("firefox").is_file() {
        set_current(apps, &v)?;
        return Ok(dir);
    }

    let base = format!("{}/{v}", src.releases_url.trim_end_matches('/'));
    let sums = get_limited(http, &format!("{base}/SHA512SUMS"), MAX_SUMS).await?;
    let sums = String::from_utf8_lossy(&sums);
    let name = tarball_path(&v);
    let want = expected_hash(&sums, &name)
        .ok_or_else(|| format!("Mozilla's checksum list has no {name}"))?;

    let part = apps.join(format!(".firefox-{v}.tar.xz.part"));
    let got = download(http, &format!("{base}/{name}"), &part, &progress).await;
    let got = match got {
        Ok(h) => h,
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            return Err(e);
        }
    };
    progress(Progress::Verifying);
    if got != want {
        let _ = std::fs::remove_file(&part);
        return Err(
            "the Firefox download does not match Mozilla's checksum, so I did not install it"
                .into(),
        );
    }

    progress(Progress::Unpacking);
    let staging = apps.join(format!(".staging-{v}"));
    let (p, s) = (part.clone(), staging.clone());
    let unpacked = tokio::task::spawn_blocking(move || unpack(&p, &s))
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r);
    let _ = std::fs::remove_file(&part);
    if let Err(e) = unpacked {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }
    if !staging.join("firefox/firefox").is_file() {
        let _ = std::fs::remove_dir_all(&staging);
        return Err("the Firefox download has no firefox program in it".into());
    }
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::rename(staging.join("firefox"), &dir).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(&staging);
    let previous = std::fs::read_to_string(apps.join("firefox.current")).unwrap_or_default();
    set_current(apps, &v)?;
    prune(apps, &v, previous.trim());
    Ok(dir)
}

/// [`install_firefox`] for a caller without an async runtime (the shell's
/// launcher thread).
pub fn install_firefox_blocking(
    src: &Source,
    apps: &Path,
    progress: impl Fn(Progress),
) -> Result<PathBuf, String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let http = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(20))
        .read_timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())?;
    rt.block_on(install_firefox(&http, src, apps, progress))
}

/// True when the last successful check for a newer Firefox is older than a day.
pub fn update_due(apps: &Path) -> bool {
    let checked = apps.join("firefox.checked");
    match std::fs::metadata(&checked).and_then(|m| m.modified()) {
        Ok(t) => t.elapsed().map(|d| d.as_secs() > 86_400).unwrap_or(true),
        Err(_) => true,
    }
}

/// Note that the newest version was just checked (see [`update_due`]).
pub fn mark_checked(apps: &Path) {
    let _ = std::fs::write(apps.join("firefox.checked"), b"");
}

async fn get_limited(http: &reqwest::Client, url: &str, max: usize) -> Result<Vec<u8>, String> {
    let mut r = http
        .get(url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("cannot reach Mozilla: {e}"))?;
    let mut out = Vec::new();
    while let Some(c) = r.chunk().await.map_err(|e| e.to_string())? {
        out.extend_from_slice(&c);
        if out.len() > max {
            return Err(format!("{url} is larger than expected"));
        }
    }
    Ok(out)
}

/// Stream `url` to `to`, returning the SHA-512 of what was written.
async fn download(
    http: &reqwest::Client,
    url: &str,
    to: &Path,
    progress: &impl Fn(Progress),
) -> Result<String, String> {
    let mut r = http
        .get(url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("cannot download Firefox: {e}"))?;
    let total = r.content_length();
    if total.is_some_and(|t| t > MAX_DOWNLOAD) {
        return Err("the Firefox download is larger than expected".into());
    }
    let mut f = std::fs::File::create(to).map_err(|e| format!("{}: {e}", to.display()))?;
    let mut h = Sha512::new();
    let mut done = 0u64;
    let mut shown = 0u64;
    progress(Progress::Downloading { done, total });
    while let Some(c) = r
        .chunk()
        .await
        .map_err(|e| format!("the Firefox download stopped: {e}"))?
    {
        done += c.len() as u64;
        if done > MAX_DOWNLOAD {
            return Err("the Firefox download is larger than expected".into());
        }
        h.update(&c);
        f.write_all(&c)
            .map_err(|e| format!("cannot save the download (is the disk full?): {e}"))?;
        // About two updates per MB is plenty for a progress line.
        if done - shown >= 512 * 1024 {
            shown = done;
            progress(Progress::Downloading { done, total });
        }
    }
    f.sync_all().map_err(|e| e.to_string())?;
    progress(Progress::Downloading { done, total });
    Ok(hex(&h.finalize()))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Unpack a .tar.xz into `dest`. Every entry must sit under `firefox/`,
/// be a plain file, folder or a symlink that stays inside the tree.
pub fn unpack(archive: &Path, dest: &Path) -> Result<(), String> {
    let _ = std::fs::remove_dir_all(dest);
    std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    let f = std::fs::File::open(archive).map_err(|e| e.to_string())?;
    let xz = liblzma::read::XzDecoder::new(std::io::BufReader::new(f));
    let mut tar = tar::Archive::new(xz);
    tar.set_preserve_permissions(true);
    tar.set_unpack_xattrs(false);
    tar.set_overwrite(true);
    for entry in tar.entries().map_err(|e| format!("bad archive: {e}"))? {
        let mut entry = entry.map_err(|e| format!("bad archive: {e}"))?;
        let path = entry.path().map_err(|e| e.to_string())?.into_owned();
        if !safe_entry(&path) {
            return Err(format!(
                "unexpected path in the archive: {}",
                path.display()
            ));
        }
        match entry.header().entry_type() {
            tar::EntryType::Regular | tar::EntryType::Directory => {}
            tar::EntryType::Symlink => {
                let target = entry
                    .link_name()
                    .map_err(|e| e.to_string())?
                    .unwrap_or_default();
                if !safe_link(&path, &target) {
                    return Err(format!(
                        "unexpected link in the archive: {}",
                        path.display()
                    ));
                }
            }
            t => return Err(format!("unexpected entry type {t:?} in the archive")),
        }
        // unpack_in also refuses `..` and absolute paths on its own.
        entry
            .unpack_in(dest)
            .map_err(|e| format!("cannot unpack (is the disk full?): {e}"))?;
    }
    Ok(())
}

fn safe_entry(p: &Path) -> bool {
    let mut parts = p.components();
    matches!(parts.next(), Some(Component::Normal(f)) if f == "firefox")
        && parts.all(|c| matches!(c, Component::Normal(_)))
}

/// A symlink is fine if, resolved from its own folder, it stays under `firefox/`.
fn safe_link(entry: &Path, target: &Path) -> bool {
    if target.is_absolute() {
        return false;
    }
    let mut depth: i32 = entry.components().count() as i32 - 1; // folders above the link
    for c in target.components() {
        match c {
            Component::ParentDir => depth -= 1,
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            _ => return false,
        }
        if depth < 1 {
            return false;
        }
    }
    true
}

fn set_current(apps: &Path, v: &str) -> Result<(), String> {
    let tmp = apps.join(".firefox.current.tmp");
    std::fs::write(&tmp, format!("{v}\n")).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, apps.join("firefox.current")).map_err(|e| e.to_string())
}

/// Keep the current and the previous version (one may still be running).
fn prune(apps: &Path, current: &str, previous: &str) {
    let Ok(rd) = std::fs::read_dir(apps) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if let Some(v) = name.strip_prefix("firefox-") {
            if v != current && v != previous && valid_version(v) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(valid_version("146.0.1"));
        assert!(valid_version("147.0"));
        assert!(!valid_version("147.0b3"));
        assert!(!valid_version("../1"));
        assert!(!valid_version(""));
        assert!(!valid_version("1..2"));
    }

    #[test]
    fn finds_hash() {
        let h = "a".repeat(128);
        let sums = format!(
            "{}  linux-x86_64/de/firefox-146.0.tar.xz\n{h}  linux-x86_64/en-US/firefox-146.0.tar.xz\n",
            "b".repeat(128)
        );
        assert_eq!(expected_hash(&sums, &tarball_path("146.0")), Some(h));
        assert_eq!(expected_hash(&sums, &tarball_path("147.0")), None);
        assert_eq!(
            expected_hash(
                "short  linux-x86_64/en-US/firefox-1.tar.xz",
                &tarball_path("1")
            ),
            None
        );
    }

    #[test]
    fn paths_and_links() {
        assert!(safe_entry(Path::new("firefox/firefox")));
        assert!(safe_entry(Path::new("firefox/browser/omni.ja")));
        assert!(!safe_entry(Path::new("other/x")));
        assert!(!safe_entry(Path::new("firefox/../x")));
        assert!(!safe_entry(Path::new("/firefox/x")));
        assert!(safe_link(Path::new("firefox/a/b"), Path::new("../c")));
        assert!(!safe_link(Path::new("firefox/b"), Path::new("../c")));
        assert!(!safe_link(Path::new("firefox/b"), Path::new("/etc/passwd")));
    }

    #[test]
    fn progress_text() {
        let p = Progress::Downloading {
            done: 42 * 1024 * 1024,
            total: Some(84 * 1024 * 1024),
        };
        assert_eq!(p.text(), "Getting Firefox: 42 of 84 MB (50%)");
    }

    fn tarball(dir: &Path, files: &[(&str, &[u8])]) -> PathBuf {
        let path = dir.join("t.tar.xz");
        let f = std::fs::File::create(&path).unwrap();
        let xz = liblzma::write::XzEncoder::new(f, 1);
        let mut b = tar::Builder::new(xz);
        for (name, data) in files {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o755);
            h.set_cksum();
            b.append_data(&mut h, name, *data).unwrap();
        }
        b.into_inner().unwrap().finish().unwrap();
        path
    }

    #[test]
    fn unpacks_and_refuses_strays() {
        let tmp = std::env::temp_dir().join(format!("getapp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let ok = tarball(&tmp, &[("firefox/firefox", b"#!/bin/sh\n")]);
        unpack(&ok, &tmp.join("out")).unwrap();
        assert!(tmp.join("out/firefox/firefox").is_file());
        let bad = tarball(&tmp, &[("evil/x", b"x")]);
        assert!(unpack(&bad, &tmp.join("out2")).is_err());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Full run against a local server: version, sums, download, unpack.
    #[tokio::test]
    async fn installs_from_a_server() {
        let tmp = std::env::temp_dir().join(format!("getapp-srv-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let tb = std::fs::read(tarball(&tmp, &[("firefox/firefox", b"#!/bin/sh\n")])).unwrap();
        let sum = hex(&Sha512::digest(&tb));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let tb2 = tb.clone();
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            loop {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = s.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let body: Vec<u8> = if req.contains("versions.json") {
                    br#"{"LATEST_FIREFOX_VERSION":"146.0"}"#.to_vec()
                } else if req.contains("SHA512SUMS") {
                    format!("{sum}  linux-x86_64/en-US/firefox-146.0.tar.xz\n").into_bytes()
                } else {
                    tb2.clone()
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(&body).await;
            }
        });
        let src = Source {
            versions_url: format!("http://127.0.0.1:{port}/versions.json"),
            releases_url: format!("http://127.0.0.1:{port}/releases"),
        };
        let apps = tmp.join("apps");
        let seen = std::sync::Mutex::new(Vec::new());
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let dir = install_firefox(&http, &src, &apps, |p| seen.lock().unwrap().push(p))
            .await
            .unwrap();
        assert_eq!(dir, apps.join("firefox-146.0"));
        assert_eq!(installed_firefox(&apps), Some(dir));
        let seen = seen.into_inner().unwrap();
        assert_eq!(seen.first(), Some(&Progress::Checking));
        assert_eq!(seen.last(), Some(&Progress::Unpacking));
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
