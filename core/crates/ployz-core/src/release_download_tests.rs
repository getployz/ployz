use std::sync::{Arc, Mutex};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

use super::*;

enum Reply {
    Hang,
    Status(&'static str),
    Body(Vec<u8>),
    Cut { body: Vec<u8>, sent: usize },
    PartialFromOffset(Vec<u8>),
}

type RangeHeaders = Arc<Mutex<Vec<Option<String>>>>;

async fn serve(
    reply: impl Fn(usize, Option<u64>) -> Reply + Send + Sync + 'static,
) -> (String, RangeHeaders) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let seen: RangeHeaders = Arc::default();
    let recorded = seen.clone();
    let reply = Arc::new(reply);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = Vec::new();
            let mut buffer = [0_u8; 1024];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                match stream.read(&mut buffer).await {
                    Ok(0) | Err(_) => break,
                    Ok(read) => request.extend_from_slice(buffer.get(..read).unwrap()),
                }
            }
            let request = String::from_utf8_lossy(&request).to_ascii_lowercase();
            let range = request
                .lines()
                .find_map(|line| line.strip_prefix("range: "))
                .map(|range| range.trim().to_owned());
            let offset = range
                .as_deref()
                .and_then(|range| range.strip_prefix("bytes="))
                .and_then(|range| range.trim_end_matches('-').parse().ok());
            let count = {
                let mut seen = recorded.lock().unwrap();
                seen.push(range);
                seen.len()
            };
            let head = |status: &str, length: usize, extra: &str| {
                format!(
                    "HTTP/1.1 {status}\r\ncontent-length: {length}\r\n{extra}connection: close\r\n\r\n"
                )
                .into_bytes()
            };
            let bytes = match reply(count, offset) {
                Reply::Hang => {
                    tokio::spawn(async move {
                        let _stream = stream;
                        std::future::pending::<()>().await;
                    });
                    continue;
                }
                Reply::Status(status) => head(status, 0, ""),
                Reply::Body(body) => [head("200 OK", body.len(), ""), body].concat(),
                Reply::Cut { body, sent } => [
                    head("200 OK", body.len(), ""),
                    body.get(..sent).unwrap().to_vec(),
                ]
                .concat(),
                Reply::PartialFromOffset(body) => {
                    let from = usize::try_from(offset.unwrap_or(0)).unwrap();
                    let rest = body.get(from..).unwrap().to_vec();
                    let range = format!(
                        "content-range: bytes {from}-{}/{}\r\n",
                        body.len() - 1,
                        body.len()
                    );
                    [head("206 Partial Content", rest.len(), &range), rest].concat()
                }
            };
            let _ = stream.write_all(&bytes).await;
            let _ = stream.shutdown().await;
        }
    });
    (format!("http://{address}"), seen)
}

fn downloads(mirrors: [&str; 2]) -> (ReleaseDownloads, Arc<Mutex<Vec<String>>>) {
    let client = crate::http_client_builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(1))
        .read_timeout(Duration::from_millis(300))
        .build()
        .unwrap();
    let said: Arc<Mutex<Vec<String>>> = Arc::default();
    let sink = said.clone();
    let downloads = ReleaseDownloads::new(client, mirrors.map(str::to_owned), move |line| {
        sink.lock().unwrap().push(line.to_owned());
    })
    .with_backoff(Duration::from_millis(10));
    (downloads, said)
}

fn archive_bytes() -> Vec<u8> {
    (0..200_000_u32).map(|n| (n % 251) as u8).collect()
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[tokio::test]
async fn a_timeout_falls_back_and_says_so_once() {
    let (primary, primary_seen) = serve(|_, _| Reply::Hang).await;
    let (fallback, _) = serve(|_, _| Reply::Body(b"fallback".to_vec())).await;
    let (downloads, said) = downloads([&primary, &fallback]);

    let fetched = downloads.get("v1.2.3/checksums.txt").await.unwrap();
    assert_eq!(fetched.as_deref(), Some(b"fallback".as_slice()));
    downloads.get("v1.2.3/checksums.txt.minisig").await.unwrap();
    assert_eq!(primary_seen.lock().unwrap().len(), 1);
    let host = |url: &str| url.trim_start_matches("http://").to_owned();
    assert_eq!(
        *said.lock().unwrap(),
        [format!(
            "{} is slow from here; downloading from {}",
            host(&primary),
            host(&fallback)
        )]
    );
}

#[tokio::test]
async fn a_refused_connection_falls_back() {
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let refused = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    let (fallback, _) = serve(|_, _| Reply::Body(b"fallback".to_vec())).await;
    let (downloads, said) = downloads([&refused, &fallback]);
    let fetched = downloads.get("v1.2.3/checksums.txt").await.unwrap();
    assert_eq!(fetched.as_deref(), Some(b"fallback".as_slice()));
    assert!(
        said.lock()
            .unwrap()
            .first()
            .unwrap()
            .contains("can't be reached")
    );
}

#[tokio::test]
async fn a_server_error_is_retried_on_the_same_mirror_then_succeeds() {
    let (primary, seen) = serve(|count, _| {
        if count == 1 {
            Reply::Status("503 Service Unavailable")
        } else {
            Reply::Body(b"primary".to_vec())
        }
    })
    .await;
    let (fallback, fallback_seen) = serve(|_, _| Reply::Body(b"fallback".to_vec())).await;
    let (downloads, said) = downloads([&primary, &fallback]);
    let fetched = downloads.get("v1.2.3/checksums.txt").await.unwrap();
    assert_eq!(fetched.as_deref(), Some(b"primary".as_slice()));
    assert_eq!(seen.lock().unwrap().len(), 2);
    assert!(fallback_seen.lock().unwrap().is_empty());
    assert!(
        said.lock()
            .unwrap()
            .first()
            .unwrap()
            .ends_with("answered 503 Service Unavailable; trying again")
    );
}

#[tokio::test]
async fn a_client_error_or_404_is_the_answer() {
    let (primary, seen) = serve(|count, _| {
        if count == 1 {
            Reply::Status("404 Not Found")
        } else {
            Reply::Status("403 Forbidden")
        }
    })
    .await;
    let (fallback, fallback_seen) = serve(|_, _| Reply::Body(b"fallback".to_vec())).await;
    let (downloads, _) = downloads([&primary, &fallback]);
    assert_eq!(downloads.get("v9.9.9/checksums.txt").await.unwrap(), None);
    let error = downloads.get("v9.9.9/checksums.txt").await.unwrap_err();
    assert!(
        matches!(&error, ReleaseDownloadError::Unreachable(unreachable) if unreachable.source.status() == Some(StatusCode::FORBIDDEN)),
        "{error:?}"
    );
    assert_eq!(seen.lock().unwrap().len(), 2);
    assert!(fallback_seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn attempts_are_bounded() {
    let (primary, seen) = serve(|_, _| Reply::Status("502 Bad Gateway")).await;
    let (downloads, _) = downloads([&primary, &primary]);
    let error = downloads.get("v1.2.3/checksums.txt").await.unwrap_err();
    let ReleaseDownloadError::Unreachable(unreachable) = error else {
        panic!("{error:?}");
    };
    assert_eq!(seen.lock().unwrap().len(), ATTEMPTS as usize);
    assert_eq!(unreachable.attempts, ATTEMPTS);
    assert_eq!(
        unreachable.headline(),
        "Couldn't reach GitHub. Run the command again (it resumes)"
    );
}

#[tokio::test]
async fn a_failure_on_the_fallback_alone_names_both_mirrors() {
    let (primary, primary_seen) = serve(|_, _| Reply::Hang).await;
    let (fallback, _) = serve(|count, _| {
        if count == 1 {
            Reply::Body(b"checksums".to_vec())
        } else {
            Reply::Status("502 Bad Gateway")
        }
    })
    .await;
    let (downloads, _) = downloads([&primary, &fallback]);
    downloads.get("v1.2.3/checksums.txt").await.unwrap();
    let error = downloads.get("v1.2.3/archive.tar.gz").await.unwrap_err();
    let ReleaseDownloadError::Unreachable(unreachable) = error else {
        panic!("{error:?}");
    };
    assert_eq!(primary_seen.lock().unwrap().len(), 1);
    assert_eq!(
        unreachable.headline(),
        "Couldn't reach GitHub or ployz.sh. Run the command again (it resumes)"
    );
}

#[tokio::test]
async fn the_final_error_leads_with_one_line_and_keeps_the_detail_below() {
    let (primary, _) = serve(|_, _| Reply::Hang).await;
    let (fallback, _) = serve(|_, _| Reply::Hang).await;
    let (downloads, _) = downloads([&primary, &fallback]);
    let error = downloads.get("v1.2.3/checksums.txt").await.unwrap_err();
    let ReleaseDownloadError::Unreachable(unreachable) = error else {
        panic!("{error:?}");
    };
    assert_eq!(
        unreachable.headline(),
        "Couldn't reach GitHub or ployz.sh. Run the command again (it resumes)"
    );
    let host = |url: &str| url.trim_start_matches("http://").to_owned();
    assert_eq!(
        unreachable.to_string(),
        format!(
            "download v1.2.3/checksums.txt from {} and {}, 4 attempts",
            host(&primary),
            host(&fallback)
        )
    );
    assert!(unreachable.source.is_timeout());
}

#[tokio::test]
async fn a_cut_off_download_resumes_with_a_range() {
    let body = archive_bytes();
    let served = body.clone();
    let (mirror, seen) = serve(move |count, _| {
        if count == 1 {
            Reply::Cut {
                body: served.clone(),
                sent: 70_000,
            }
        } else {
            Reply::PartialFromOffset(served.clone())
        }
    })
    .await;
    let (downloads, _) = downloads([&mirror, &mirror]);
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("ployzd_linux_amd64.tar.gz");

    let fetched = downloads
        .archive("v1.2.3/ployzd_linux_amd64.tar.gz", &path, &sha256(&body))
        .await
        .unwrap();
    assert_eq!(fetched, Fetched::Downloaded);
    assert_eq!(fs::read(&path).unwrap(), body);
    assert!(!part_path(&path).exists());
    let seen = seen.lock().unwrap();
    assert_eq!(seen.first().unwrap(), &None);
    let resumed_from = seen.get(1).unwrap().as_deref().unwrap();
    let offset: u64 = resumed_from
        .trim_start_matches("bytes=")
        .trim_end_matches('-')
        .parse()
        .unwrap();
    assert!(offset > 0 && offset <= 70_000, "{resumed_from}");
}

#[tokio::test]
async fn a_rerun_resumes_what_an_earlier_run_left() {
    let body = archive_bytes();
    let served = body.clone();
    let (mirror, seen) = serve(move |_, _| Reply::PartialFromOffset(served.clone())).await;
    let (downloads, _) = downloads([&mirror, &mirror]);
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("v1.2.3").join("archive.tar.gz");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(part_path(&path), body.get(..50_000).unwrap()).unwrap();

    downloads
        .archive("v1.2.3/archive.tar.gz", &path, &sha256(&body))
        .await
        .unwrap();
    assert_eq!(fs::read(&path).unwrap(), body);
    assert_eq!(*seen.lock().unwrap(), [Some("bytes=50000-".to_owned())]);
}

#[tokio::test]
async fn a_kept_archive_skips_the_download() {
    let body = archive_bytes();
    let (mirror, seen) = serve(|_, _| Reply::Status("500 Internal Server Error")).await;
    let (downloads, _) = downloads([&mirror, &mirror]);
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("archive.tar.gz");
    fs::write(&path, &body).unwrap();

    let fetched = downloads
        .archive("v1.2.3/archive.tar.gz", &path, &sha256(&body))
        .await
        .unwrap();
    assert_eq!(fetched, Fetched::Kept);
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_cache_rejects_a_file_whose_hash_does_not_match() {
    let body = archive_bytes();
    let served = body.clone();
    let (mirror, seen) = serve(move |_, _| Reply::Body(served.clone())).await;
    let (downloads, _) = downloads([&mirror, &mirror]);
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("archive.tar.gz");
    fs::write(&path, b"tampered").unwrap();

    let fetched = downloads
        .archive("v1.2.3/archive.tar.gz", &path, &sha256(&body))
        .await
        .unwrap();
    assert_eq!(fetched, Fetched::Downloaded);
    assert_eq!(fs::read(&path).unwrap(), body);
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_download_that_does_not_match_is_removed() {
    let (mirror, _) = serve(|_, _| Reply::Body(b"not the archive".to_vec())).await;
    let (downloads, _) = downloads([&mirror, &mirror]);
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("archive.tar.gz");
    fs::write(part_path(&path), b"stale").unwrap();

    let error = downloads
        .archive("v1.2.3/archive.tar.gz", &path, &sha256(&archive_bytes()))
        .await
        .unwrap_err();
    assert!(
        matches!(error, ReleaseDownloadError::Mismatch { .. }),
        "{error:?}"
    );
    assert!(!path.exists());
    assert!(!part_path(&path).exists());
}

#[test]
fn the_cache_keeps_one_release() {
    let root = tempfile::tempdir().unwrap();
    let cache = ReleaseCache::new(root.path());
    let old = MachineVersion::parse("0.4.5").unwrap();
    let new = MachineVersion::parse("0.4.6").unwrap();
    cache
        .keep_signed_checksums(&old, b"old", b"old sig")
        .unwrap();
    assert_eq!(cache.signed_checksums(&old).unwrap().checksums, b"old");

    cache
        .keep_signed_checksums(&new, b"new", b"new sig")
        .unwrap();
    assert!(cache.signed_checksums(&old).is_none());
    let kept = cache.signed_checksums(&new).unwrap();
    assert_eq!(
        (kept.checksums, kept.signature),
        (b"new".to_vec(), b"new sig".to_vec())
    );
    assert_eq!(
        cache.archive(&new, "ab12", "ployzd_linux_amd64.tar.gz"),
        root.path().join("v0.4.6/ab12/ployzd_linux_amd64.tar.gz")
    );

    cache.forget(&new);
    assert!(cache.signed_checksums(&new).is_none());
}
