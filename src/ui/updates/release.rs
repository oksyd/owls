//! The tray talks only to the public release endpoint. Never follow a URL
//! supplied in a release body or use a server-provided path as a local path.
use std::{
    env::consts,
    io::{Read, Write},
    thread,
    time::{Duration, Instant},
};

use super::install;
use graviola::{
    hashing::{Hash, HashContext, Sha256},
    signing::eddsa::Ed25519VerifyingKey,
};
use reqx::{
    ErrorCode, TlsRootStore,
    blocking::{Client, ResponseStream},
    prelude::{RedirectPolicy, RetryPolicy, StatusPolicy},
};
use semver::Version;
use serde::Deserialize;
use tokio::sync::{mpsc, oneshot};
use url::Url;

const LATEST: &str = "https://api.github.com/repos/oksyd/owls/releases/latest";
const DOWNLOAD: &str = "https://github.com/oksyd/owls/releases/download";
const PUBLIC_KEY: Option<&str> = option_env!("OWLS_UPDATE_PUBLIC_KEY");
const MAX_BINARY: u64 = 128 * 1024 * 1024;
const METADATA_TIMEOUT: Duration = Duration::from_secs(20);

// Only localization keys cross into the UI. Transport errors can include URLs.
type Result<T> = std::result::Result<T, &'static str>;

pub(in crate::ui) fn validate_proxy(input: &str) -> Result<()> {
    if input.is_empty() {
        return Ok(());
    }
    let address = input.strip_prefix("http://").ok_or("proxy")?;
    let (host, port) = address.rsplit_once(':').ok_or("proxy")?;
    if host.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_:[]".contains(&b))
        || !port.bytes().all(|b| b.is_ascii_digit())
        || !port.parse::<u16>().is_ok_and(|p| p > 0)
        || !Url::parse(input).is_ok_and(|u| u.has_host())
    {
        return Err("proxy");
    }
    Ok(())
}

fn release_url(base: Option<&Url>, address: &str) -> Result<Url> {
    let mut url = Url::options()
        .base_url(base)
        .parse(address)
        .map_err(|_| "network")?;
    let allowed = url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(
            url.host_str(),
            Some(
                "api.github.com"
                    | "github.com"
                    | "release-assets.githubusercontent.com"
                    | "objects.githubusercontent.com"
                    | "github-releases.githubusercontent.com"
            )
        );
    if !allowed {
        return Err("network");
    }
    url.set_fragment(None);
    Ok(url)
}

fn client(proxy: &str) -> Result<Client> {
    validate_proxy(proxy)?;
    let mut builder = Client::builder(LATEST)
        .try_default_header("User-Agent", concat!("Owls/", env!("CARGO_PKG_VERSION")))
        .map_err(|_| "network")?
        .tls_root_store(TlsRootStore::WebPki)
        .connect_timeout(Duration::from_secs(10))
        .retry_policy(RetryPolicy::disabled())
        .redirect_policy(RedirectPolicy::none())
        .default_status_policy(StatusPolicy::Response);
    if !proxy.is_empty() {
        builder = builder.http_proxy(proxy.parse().map_err(|_| "proxy")?);
    }
    builder.build().map_err(|_| "network")
}

// Validate each GitHub redirect before connecting. All hops and the streamed
// response body share the original deadline.
fn get(
    client: &Client,
    address: &str,
    timeout: Duration,
    canceled: &dyn Fn() -> bool,
) -> Result<ResponseStream> {
    let started = Instant::now();
    let mut url = release_url(None, address)?;
    for _ in 0..5 {
        if canceled() {
            return Err("network");
        }
        let remaining = timeout.checked_sub(started.elapsed()).ok_or("network")?;
        let mut request = client
            .get(url.as_str())
            .request_timeout(remaining)
            .total_timeout(Some(remaining));
        if url.host_str() == Some("api.github.com") {
            request = request
                .try_header("Accept", "application/vnd.github+json")
                .map_err(|_| "network")?;
        }
        let response = request.send_stream().map_err(|_| "network")?;
        if canceled() {
            return Err("network");
        }
        if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            return Ok(response);
        }
        let location = response
            .headers()
            .get("location")
            .and_then(|value| value.to_str().ok())
            .ok_or("network")?;
        url = release_url(Some(&url), location)?;
    }
    Err("network")
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    prerelease: bool,
    draft: bool,
    body: Option<String>,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    state: String,
    digest: Option<String>,
}

#[derive(Debug)]
pub(super) enum Check {
    Current,
    Unavailable,
    New {
        version: String,
        notes: String,
        binary: Option<Binary>,
    },
}

#[derive(Clone, Debug)]
pub(super) struct Binary {
    url: String,
    name: String,
    size: u64,
    pub sha: String,
}

impl Binary {
    pub(super) fn download_size(&self) -> String {
        match self.size {
            n @ 0..1024 => format!("{n} B"),
            n @ 1024..1_048_576 => format!("{:.1} KiB", n as f64 / 1024.),
            n => format!("{:.1} MiB", n as f64 / 1_048_576.),
        }
    }
}

fn unique<'a>(assets: &'a [Asset], name: &str) -> Option<&'a Asset> {
    let mut matching = assets.iter().filter(|a| a.name == name);
    let asset = matching.next()?;
    (asset.state == "uploaded" && matching.next().is_none()).then_some(asset)
}

fn hex32(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut bytes = [0; 32];
    for (n, b) in bytes.iter_mut().enumerate() {
        *b = u8::from_str_radix(&text[2 * n..2 * n + 2], 16).ok()?;
    }
    Some(bytes)
}

// Keep GitHub's generated changelog readable in a narrow flyout. The body
// stays plain text. The only external link is the fixed Releases action.
fn release_notes(body: &str) -> String {
    const LIMIT: usize = 2048;
    let mut input = body.chars();
    let text: String = input
        .by_ref()
        .take(LIMIT)
        .filter(|c| !c.is_control() || c.is_whitespace())
        .collect();
    let mut lines = text.lines().map(str::trim).filter(|s| !s.is_empty());
    let mut notes = String::new();
    for line in lines.by_ref().take(32) {
        if !notes.is_empty() {
            notes.push('\n');
        }
        let line = line.strip_prefix("## ").unwrap_or(line);
        if let Some(item) = line.strip_prefix("* ") {
            notes.push_str("• ");
            notes.push_str(item);
        } else {
            notes.push_str(line);
        }
    }
    if input.next().is_some() || lines.next().is_some() {
        notes.push('…');
    }
    notes
}

fn select(release: Release, current: &Version, managed: bool, signed: bool) -> Result<Check> {
    let tag = release
        .tag_name
        .strip_prefix('v')
        .unwrap_or(&release.tag_name);
    let version = Version::parse(tag).map_err(|_| "release")?;
    if release.draft || release.prerelease || !version.pre.is_empty() || !version.build.is_empty() {
        return Err("release");
    }
    if !version.cmp_precedence(current).is_gt() {
        return Ok(Check::Current);
    }
    let notes = release_notes(release.body.as_deref().unwrap_or_default());
    let binary = if managed {
        None
    } else {
        let name = format!(
            "owls-{version}-{}-{}{}",
            consts::OS,
            consts::ARCH,
            consts::EXE_SUFFIX
        );
        let asset = unique(&release.assets, &name).ok_or("asset")?;
        if !(1..=MAX_BINARY).contains(&asset.size) {
            return Err("asset");
        }
        let sha = asset
            .digest
            .as_deref()
            .and_then(|s| s.strip_prefix("sha256:"))
            .filter(|s| hex32(s).is_some())
            .ok_or("integrity")?
            .to_ascii_lowercase();
        if signed && !unique(&release.assets, &format!("{name}.sig")).is_some_and(|a| a.size == 64)
        {
            return Err("signature");
        }
        Some(Binary {
            url: format!("{DOWNLOAD}/{}/{name}", release.tag_name),
            name,
            size: asset.size,
            sha,
        })
    };
    Ok(Check::New {
        version: version.to_string(),
        notes,
        binary,
    })
}

fn verify(key: &str, binary: &Binary, sig: &[u8]) -> Result<()> {
    let message = format!("owls-update-v1\n{}\n{}\n", binary.name, binary.sha);
    Ed25519VerifyingKey::from_bytes(&hex32(key).ok_or("signature")?)
        .and_then(|public_key| public_key.verify(sig, message.as_bytes()))
        .map_err(|_| "signature")
}

// A stalled network request must not hold up the tray or runtime shutdown.
pub(super) async fn check(proxy: String) -> Result<Check> {
    let (tx, rx) = oneshot::channel();
    thread::Builder::new()
        .spawn(move || {
            let result = check_release(&proxy, &|| tx.is_closed());
            let _ = tx.send(result);
        })
        .map_err(|_| "network")?;
    rx.await.map_err(|_| "network")?
}

fn check_release(proxy: &str, canceled: &dyn Fn() -> bool) -> Result<Check> {
    let client = client(proxy)?;
    let response = get(&client, LATEST, METADATA_TIMEOUT, canceled)?;
    let update = latest(response, super::install::managed(), PUBLIC_KEY.is_some())?;
    // Pin the signed name and digest before offering the user an installation.
    if let (
        Some(key),
        Check::New {
            binary: Some(binary),
            ..
        },
    ) = (PUBLIC_KEY, &update)
    {
        let response = get(
            &client,
            &format!("{}.sig", binary.url),
            METADATA_TIMEOUT,
            canceled,
        )?;
        if response.status() != 200 {
            return Err("signature");
        }
        let sig = response.into_bytes_limited(64).map_err(|_| "signature")?;
        verify(key, binary, &sig)?;
    }
    Ok(update)
}

fn latest(response: ResponseStream, managed: bool, signed: bool) -> Result<Check> {
    match response.status().as_u16() {
        200 => (),
        404 => return Ok(Check::Unavailable),
        403 | 429 => return Err("rate_limit"),
        _ => return Err("network"),
    }
    let release = response
        .into_json_limited(2 * 1024 * 1024)
        .map_err(|error| match error.code() {
            ErrorCode::ResponseBodyTooLarge
            | ErrorCode::DeserializeJson
            | ErrorCode::DecodeContentEncoding => "release",
            _ => "network",
        })?;
    let current = Version::parse(env!("CARGO_PKG_VERSION")).map_err(|_| "release")?;
    select(release, &current, managed, signed)
}

pub(super) async fn download(
    proxy: String,
    binary: Binary,
    progress: impl Fn(i32),
) -> Result<install::Download> {
    let download = install::begin().map_err(|_| "install")?;
    transfer(
        &download.file,
        binary,
        move |url, canceled| get(&client(&proxy)?, url, Duration::from_secs(600), canceled),
        progress,
    )
    .await?;
    Ok(download)
}

async fn transfer(
    file: &std::fs::File,
    binary: Binary,
    fetch: impl FnOnce(&str, &dyn Fn() -> bool) -> Result<ResponseStream> + Send + 'static,
    progress: impl Fn(i32),
) -> Result<()> {
    enum Event {
        Progress(i32),
        Finished(Result<()>),
    }

    // Keep every open file handle in the cancelable task while the network
    // thread is blocked. A late response must not write into a canceled stage.
    let output = std::sync::Arc::new(file.try_clone().map_err(|_| "install")?);
    let writer = DownloadWriter(std::sync::Arc::downgrade(&output));
    let (tx, mut rx) = mpsc::channel(1);
    thread::Builder::new()
        .spawn(move || {
            let result = fetch(&binary.url, &|| tx.is_closed()).and_then(|response| {
                save(response, &binary, writer, |percent| {
                    tx.blocking_send(Event::Progress(percent))
                        .map_err(|_| "network")
                })
            });
            let _ = tx.blocking_send(Event::Finished(result));
        })
        .map_err(|_| "network")?;

    // Reset the idle deadline on every chunk, even for slow links where the
    // rounded percentage stays unchanged across several reads.
    let mut last = 0;
    loop {
        match tokio::time::timeout(Duration::from_secs(30), rx.recv()).await {
            Ok(Some(Event::Progress(percent))) => {
                if percent > last {
                    progress(percent);
                    last = percent;
                }
            }
            Ok(Some(Event::Finished(result))) => return result,
            _ => return Err("network"),
        }
    }
}

struct DownloadWriter(std::sync::Weak<std::fs::File>);

impl Write for DownloadWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let file = self.0.upgrade().ok_or(std::io::ErrorKind::BrokenPipe)?;
        (&*file).write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let file = self.0.upgrade().ok_or(std::io::ErrorKind::BrokenPipe)?;
        (&*file).flush()
    }
}

fn save(
    mut response: ResponseStream,
    binary: &Binary,
    mut file: impl Write,
    progress: impl Fn(i32) -> Result<()>,
) -> Result<()> {
    if response.status() != 200 {
        return Err("network");
    }
    if let Some(length) = response.headers().get("content-length")
        && length.to_str().ok().and_then(|s| s.parse().ok()) != Some(binary.size)
    {
        return Err("integrity");
    }
    let mut digest = Sha256::new();
    let mut size = 0;
    let mut header = Vec::new();
    let mut buffer = vec![0; 65536];
    loop {
        let n = response.read(&mut buffer).map_err(|_| "network")?;
        if n == 0 {
            break;
        }
        let chunk = &buffer[..n];
        size += n as u64;
        if size > binary.size {
            return Err("integrity");
        }
        header.extend_from_slice(&chunk[..n.min(buffer.len() - header.len())]);
        file.write_all(chunk).map_err(|_| "install")?;
        digest.update(chunk);
        progress((size * 100 / binary.size) as i32)?;
    }
    file.flush().map_err(|_| "install")?;
    if size != binary.size || digest.finish().as_ref() != hex32(&binary.sha).ok_or("integrity")? {
        return Err("integrity");
    }
    if !native_executable(&header) {
        return Err("asset");
    }
    Ok(())
}

// Catch a mislabeled archive or an executable built for another architecture.
#[cfg(target_os = "linux")]
fn native_executable(header: &[u8]) -> bool {
    header.len() >= 64 && header.starts_with(b"\x7fELF\x02\x01") && header[18..20] == [62, 0]
}

#[cfg(windows)]
fn native_executable(header: &[u8]) -> bool {
    if header.len() < 64 || !header.starts_with(b"MZ") {
        return false;
    }
    let pe = u32::from_le_bytes(header[60..64].try_into().unwrap()) as usize;
    header
        .get(pe..)
        .is_some_and(|bytes| bytes.starts_with(b"PE\0\0\x64\x86"))
}

#[cfg(test)]
mod tests;
