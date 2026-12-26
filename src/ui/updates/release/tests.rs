use super::*;
use serde_json::json;
use std::net::TcpListener;
use std::{cell::Cell, fmt::Write as _};

fn hex(bytes: &[u8]) -> String {
    let mut text = String::new();
    for byte in bytes {
        write!(text, "{byte:02x}").unwrap();
    }
    text
}

fn sample() -> Vec<u8> {
    let mut buf = vec![0; 96];
    if cfg!(windows) {
        buf[..2].copy_from_slice(b"MZ");
        buf[60] = 64;
        buf[64..70].copy_from_slice(b"PE\0\0\x64\x86");
    } else {
        buf[..6].copy_from_slice(b"\x7fELF\x02\x01");
        buf[18] = 62;
    }
    buf
}

fn fixture() -> serde_json::Value {
    let asset = if cfg!(windows) {
        "owls-99.10.0-windows-x86_64.exe"
    } else {
        "owls-99.10.0-linux-x86_64"
    };
    let sha = hex(Sha256::hash(&sample()).as_ref());
    json!({
        "tag_name": "99.10.0", "draft": false, "prerelease": false, "body": "First\n\nSecond",
        "assets": [
            {"name": asset, "state": "uploaded", "size": sample().len(),
             "browser_download_url": "https://example.invalid/wrong", "digest": format!("sha256:{sha}")},
            {"name": format!("{asset}.sig"), "state": "uploaded", "size": 64}
        ]
    })
}

#[test]
fn retry_keeps_the_same_release_and_digest_without_a_metadata_request() {
    use super::super::{Action, Updater};

    let updater = Updater::default();
    let release = select(
        serde_json::from_value(fixture()).unwrap(),
        &Version::new(99, 9, 0),
        false,
        false,
    )
    .unwrap();
    updater.result.replace(Some(release));
    let offered = updater.binary().unwrap();
    for error in ["network", "install", "busy", "integrity"] {
        assert_eq!(updater.failure(Action::Download, error), error);
        assert_eq!(updater.failure(Action::Automatic, "network"), "");
        let retry = updater.binary().unwrap();
        assert_eq!(retry.url, offered.url);
        assert_eq!(retry.sha, offered.sha);
        assert_eq!(retry.size, offered.size);
    }
    assert_eq!(updater.failure(Action::Check, "signature"), "signature");
    assert!(updater.binary().is_none());
}

#[test]
fn proxy_and_redirect_boundaries() {
    for proxy in [
        "",
        "http://localhost:80",
        "http://127.0.0.1:8080",
        "http://[::1]:8080",
    ] {
        assert!(validate_proxy(proxy).is_ok());
    }
    for proxy in [
        "http://",
        "127.0.0.1:8080",
        "http://x",
        "https://proxy:123",
        "http://x:0",
        "http://proxy:65536",
        "http://x:9/?",
        "http://x:9/path:80",
        "http://u:p@host:80",
        "http://host:90\n",
        "socks5://host:999",
    ] {
        assert_eq!(validate_proxy(proxy), Err("proxy"), "{proxy}");
    }
    for url in [
        LATEST,
        DOWNLOAD,
        "https://release-assets.githubusercontent.com/file",
    ] {
        assert!(release_url(None, url).is_ok());
    }
    for url in [
        "http://github.com/foo",
        "https://github.com.evil.invalid",
        "https://github.com:9090",
        "https://u@github.com",
        "https://127.0.0.1/",
    ] {
        assert!(release_url(None, url).is_err());
    }
    let base = release_url(None, DOWNLOAD).unwrap();
    assert_eq!(
        release_url(Some(&base), "/asset?token=abc%2F123#part")
            .unwrap()
            .as_str(),
        "https://github.com/asset?token=abc%2F123"
    );
    for target in [
        "//example.invalid/file",
        "http://github.com/file",
        "//u@github.com",
    ] {
        assert!(release_url(Some(&base), target).is_err());
    }
}

#[test]
fn stable_only_no_downgrades_and_no_unverified_or_ambiguous_assets() {
    let parse = |value, managed, signed| {
        select(
            serde_json::from_value(value).unwrap(),
            &Version::new(99, 9, 0),
            managed,
            signed,
        )
    };
    for tag in ["99.9.0", "99.8.9", "v99.9.0"] {
        let mut release = fixture();
        release["tag_name"] = json!(tag);
        assert!(matches!(parse(release, false, false), Ok(Check::Current)));
    }
    for tag in ["99.10.0-beta.1", "99.10.0+extra", "99.10.0/other"] {
        let mut release = fixture();
        release["tag_name"] = json!(tag);
        assert_eq!(parse(release, false, false).unwrap_err(), "release");
    }
    for key in ["draft", "prerelease"] {
        let mut release = fixture();
        release[key] = json!(true);
        assert_eq!(parse(release, false, false).unwrap_err(), "release");
    }
    let mut release = fixture();
    release["assets"] = json!([]);
    assert!(matches!(
        parse(release.clone(), true, true),
        Ok(Check::New { binary: None, .. })
    ));
    assert_eq!(parse(release, false, false).unwrap_err(), "asset");
    for (key, value) in [
        ("digest", json!(null)),
        ("digest", json!("sha256:abc")),
        ("size", json!(MAX_BINARY + 1)),
        ("state", json!("open")),
        ("name", json!("wrong-platform")),
    ] {
        let mut release = fixture();
        release["assets"][0][key] = value;
        assert!(parse(release, false, false).is_err());
    }
    let mut release = fixture();
    release["assets"][1] = release["assets"][0].clone();
    assert_eq!(parse(release, false, false).unwrap_err(), "asset");
    let mut release = fixture();
    release["assets"].as_array_mut().unwrap().pop();
    assert_eq!(parse(release, false, true).unwrap_err(), "signature");
}

#[test]
fn signature_binds_exact_platform_version_and_download_digest() {
    // Signed once with the OpenSSL command and message format in release.yml.
    // This fixture also checks interoperability independently of the verifier.
    let mut binary = Binary {
        url: DOWNLOAD.into(),
        name: "owls-1.2.3-linux-x86_64".into(),
        size: 16,
        sha: hex(Sha256::hash(b"Owls update test").as_ref()),
    };
    let key = "23d45784bd8e94e16416ba730fa69da07808c0e3c86f61e82035e3ffc29cdeee";
    let signed = [
        147, 248, 62, 171, 55, 120, 50, 12, 110, 200, 193, 45, 89, 100, 94, 97, 2, 252, 206, 138,
        188, 218, 113, 86, 36, 105, 243, 44, 178, 26, 47, 209, 114, 97, 126, 246, 199, 2, 83, 30,
        33, 35, 38, 135, 239, 75, 86, 205, 30, 38, 45, 74, 210, 50, 45, 66, 80, 4, 231, 137, 253,
        240, 25, 1,
    ];
    assert_eq!(verify(key, &binary, &signed), Ok(()));
    assert_eq!(verify(key, &binary, &[0; 64]), Err("signature"));
    assert_eq!(verify(key, &binary, &signed[..63]), Err("signature"));
    assert_eq!(verify("bad key", &binary, &signed), Err("signature"));
    binary.name.push('z');
    assert!(verify(key, &binary, &signed).is_err());
    binary.name.pop();
    binary.sha = "01".repeat(32);
    assert!(verify(key, &binary, &signed).is_err());
}

// An isolated loopback server. Neither production URL nor TLS policy is configurable.
fn respond(listener: TcpListener, status: u16, headers: String, body: Vec<u8>) -> String {
    let (mut stream, _) = listener.accept().unwrap();
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        stream.read_exact(&mut byte).unwrap();
        request.push(byte[0]);
    }
    let response = format!("HTTP/1.1 {status} Test\r\n{headers}Connection: close\r\n\r\n");
    stream.write_all(response.as_bytes()).unwrap();
    // A client enforcing its byte limit can close the socket early.
    let _ = stream.write_all(&body);
    String::from_utf8(request).unwrap()
}

fn response(status: u16, body: Vec<u8>) -> ResponseStream {
    raw_response(status, format!("Content-Length: {}\r\n", body.len()), body)
}

fn raw_response(status: u16, headers: String, body: Vec<u8>) -> ResponseStream {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.local_addr().unwrap());
    thread::spawn(move || respond(server, status, headers, body));
    client("").unwrap().get(url).send_stream().unwrap()
}

#[test]
fn transport_returns_redirects_for_validation_before_following() {
    let redirect = raw_response(302, "Location: /elsewhere\r\n".into(), vec![]);
    assert_eq!(redirect.status(), 302);
    assert_eq!(redirect.headers()["location"], "/elsewhere");
}

#[test]
fn http_proxy_receives_https_connect_and_failure_does_not_switch_to_direct() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy = format!("http://{}", server.local_addr().unwrap());
    let destination = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = destination.local_addr().unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    thread::spawn(move || {
        sender
            .send(respond(server, 502, String::new(), vec![]))
            .unwrap()
    });
    assert!(
        client(&proxy)
            .unwrap()
            .get(format!("https://{address}/"))
            .send_stream()
            .is_err()
    );
    let request = receiver.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(request.starts_with(&format!("CONNECT {address} HTTP/1.1")));
    destination.set_nonblocking(true).unwrap();
    assert_eq!(
        destination.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn release_notes_keep_changelog_lines_and_mark_truncation() {
    assert_eq!(
        release_notes("## Changes\r\n \n* Keyboard\n* Dis\u{0}play\r\n"),
        "Changes\n• Keyboard\n• Display"
    );
    assert_eq!(release_notes(" \n\t\r\n"), "");
    assert_eq!(release_notes(&"x\n".repeat(32)).lines().count(), 32);
    assert!(release_notes(&"x\n".repeat(33)).ends_with('…'));
    assert_eq!(
        release_notes(&"•".repeat(2049)),
        format!("{}…", "•".repeat(2048))
    );
}

#[test]
fn download_size_uses_the_selected_release_asset() {
    for (size, expected) in [
        (96, "96 B"),
        (1536, "1.5 KiB"),
        (13_107_200, "12.5 MiB"),
        (MAX_BINARY, "128.0 MiB"),
    ] {
        let mut metadata = fixture();
        metadata["assets"][0]["size"] = json!(size);
        let Check::New {
            binary: Some(binary),
            ..
        } = select(
            serde_json::from_value(metadata).unwrap(),
            &Version::new(1, 0, 0),
            false,
            false,
        )
        .unwrap()
        else {
            panic!()
        };
        assert_eq!(binary.download_size(), expected);
    }
}

#[test]
fn mock_release_download_rejects_tampering_and_bad_metadata() {
    let metadata = response(200, fixture().to_string().into_bytes());
    let Check::New {
        version,
        notes,
        binary: Some(mut binary),
    } = latest(metadata, false, false).unwrap()
    else {
        panic!()
    };
    assert_eq!(
        (version.as_str(), notes.as_str()),
        ("99.10.0", "First\nSecond")
    );
    assert_eq!(binary.url, format!("{DOWNLOAD}/99.10.0/{}", binary.name));
    let mut written = Vec::new();
    save(response(200, sample()), &binary, &mut written, |_| Ok(())).unwrap();
    assert_eq!(written, sample());
    for bad in [vec![], vec![1; 96], vec![0; 97]] {
        assert_eq!(
            save(response(200, bad), &binary, std::io::sink(), |_| Ok(())).unwrap_err(),
            "integrity"
        );
    }
    let archive = vec![0; 96];
    binary.sha = hex(Sha256::hash(&archive).as_ref());
    assert_eq!(
        save(response(200, archive), &binary, std::io::sink(), |_| Ok(())).unwrap_err(),
        "asset"
    );
    assert!(matches!(
        latest(response(404, vec![]), false, false),
        Ok(Check::Unavailable)
    ));
    assert_eq!(
        latest(response(429, vec![]), false, false).unwrap_err(),
        "rate_limit"
    );
    let mut oversized = fixture().to_string().into_bytes();
    oversized.resize(2 * 1024 * 1024 + 1, b' ');
    for body in [b"malformed".to_vec(), oversized] {
        assert_eq!(
            latest(response(200, body), false, false).unwrap_err(),
            "release"
        );
    }
}

#[tokio::test]
async fn chunked_download_verifies_the_entire_stream_and_enforces_the_size_limit() {
    let mut bytes = sample();
    bytes.resize(128 * 1024 + 1, 42);
    let mut binary = Binary {
        url: DOWNLOAD.to_owned(),
        name: "owls".to_owned(),
        size: bytes.len() as u64,
        sha: hex(Sha256::hash(&bytes).as_ref()),
    };
    let mut body = Vec::new();
    for part in bytes.chunks(8192) {
        body.extend_from_slice(format!("{:x}\r\n", part.len()).as_bytes());
        body.extend_from_slice(part);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(b"0\r\n\r\n");
    let stream = |body| raw_response(200, "Transfer-Encoding: chunked\r\n".into(), body);
    binary.size -= 1;
    assert_eq!(
        save(stream(body.clone()), &binary, std::io::sink(), |_| Ok(())).unwrap_err(),
        "integrity"
    );
    binary.size += 1;
    let progress = Cell::new(0);
    let file = tempfile::NamedTempFile::new().unwrap();
    transfer(
        file.as_file(),
        binary,
        move |_, _| Ok(stream(body)),
        |percent| {
            assert!(percent > progress.get());
            progress.set(percent);
        },
    )
    .await
    .unwrap();
    assert_eq!(progress.get(), 100);
    assert_eq!(std::fs::read(file.path()).unwrap(), bytes);
}

#[test]
fn exiting_during_a_stalled_download_does_not_wait_for_the_network() {
    stalled_download(false);
}

#[test]
fn canceling_a_stalled_download_removes_the_partial_file_before_the_worker_returns() {
    stalled_download(true);
}

fn stalled_download(cancel: bool) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let (started, ready) = oneshot::channel();
    let (resume, wait) = std::sync::mpsc::channel();
    let (done, stopped) = std::sync::mpsc::channel();
    let binary = Binary {
        url: DOWNLOAD.into(),
        name: "owls".into(),
        size: 1,
        sha: String::new(),
    };
    let file = tempfile::NamedTempFile::new().unwrap();
    let partial = file.path().to_owned();
    let task = runtime.spawn(async move {
        transfer(
            file.as_file(),
            binary,
            move |_, canceled| {
                started.send(()).unwrap();
                let _ = wait.recv_timeout(Duration::from_secs(5));
                let _ = done.send(canceled());
                Err("network")
            },
            |_| {},
        )
        .await
    });
    runtime.block_on(ready).unwrap();
    if cancel {
        task.abort();
        assert!(runtime.block_on(task).unwrap_err().is_cancelled());
    } else {
        drop(runtime);
    }
    assert!(!partial.exists());
    // Cancellation and shutdown both finish before the socket unblocks.
    resume.send(()).unwrap();
    assert!(stopped.recv_timeout(Duration::from_secs(2)).unwrap());
}
