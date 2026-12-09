use super::*;

fn from_env() -> Option<Bucket> {
    let var = |name| std::env::var(name).ok();
    let endpoint = var("R2_ENDPOINT")?.parse().ok()?;
    Bucket::open(
        &endpoint,
        &var("R2_BUCKET")?,
        &var("R2_REGION").unwrap_or_else(|| "auto".into()),
        &BucketCredentials {
            access_key_id: var("AWS_ACCESS_KEY_ID")?,
            secret_access_key: var("AWS_SECRET_ACCESS_KEY")?,
        },
    )
    .ok()
}

#[test]
fn an_object_key_names_its_upload_and_attempt() {
    let volume = VolumeOrigin::from_bytes([1; 32]);
    let attempt = Uuid::from_u128(2);
    let key = attempt_prefix(volume, 42, attempt).join("manifest");
    assert_eq!(upload_of(volume, &key), Some((42, attempt)));
    assert_eq!(upload_of(volume, &catalog_key(volume)), None);
    assert_eq!(upload_of(VolumeOrigin::from_bytes([3; 32]), &key), None);
}

#[tokio::test]
#[ignore = "needs an R2 test bucket in R2_* and AWS_* variables"]
async fn a_catalog_write_lands_only_against_the_version_it_read() {
    let bucket = from_env().expect("R2 test bucket settings");
    let mut random = [0; 32];
    random[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    let volume = VolumeOrigin::from_bytes(random);
    let key = catalog_key(volume);

    let first = bucket.create(&key, b"one".to_vec()).await.unwrap();
    assert!(matches!(
        bucket.create(&key, b"again".to_vec()).await,
        Err(BucketError::Conflict(_))
    ));
    let second = bucket.replace(&key, b"two".to_vec(), &first).await.unwrap();
    assert!(matches!(
        bucket.replace(&key, b"stale".to_vec(), &first).await,
        Err(BucketError::Conflict(_))
    ));
    let read = bucket.read(&key).await.unwrap().unwrap();
    assert_eq!(read.bytes.as_ref(), b"two");
    assert_eq!(read.etag, second);

    let chunk = attempt_prefix(volume, 0, Uuid::new_v4()).join("00000000");
    bucket.create(&chunk, vec![7; 1024]).await.unwrap();
    let mut listed = bucket.list(&volume_prefix(volume)).await.unwrap();
    listed.sort();
    assert_eq!(listed, vec![chunk.clone(), key.clone()]);
    for gone in listed {
        bucket.delete(&gone).await.unwrap();
    }
    bucket.delete(&chunk).await.unwrap();
    assert_eq!(bucket.read(&key).await.unwrap(), None);
    assert!(
        bucket
            .list(&volume_prefix(volume))
            .await
            .unwrap()
            .is_empty()
    );
}

async fn answering(response: String) -> (url::Url, tokio::sync::mpsc::UnboundedReceiver<String>) {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    let (heard, requests) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = Vec::new();
            let mut buffer = [0; 1024];
            while !request.windows(4).any(|end| end == b"\r\n\r\n") {
                let read = stream.read(&mut buffer).await.unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(buffer.get(..read).unwrap_or_default());
            }
            let line = String::from_utf8_lossy(&request)
                .lines()
                .next()
                .unwrap_or_default()
                .to_owned();
            heard.send(line).unwrap();
            stream.write_all(response.as_bytes()).await.unwrap();
        }
    });
    (url, requests)
}

#[tokio::test]
async fn a_bucket_never_follows_a_redirect_away_from_its_endpoint() {
    let (elsewhere, mut followed) =
        answering("HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".into()).await;
    let (endpoint, mut asked) = answering(format!(
        "HTTP/1.1 307 Temporary Redirect\r\nlocation: {elsewhere}backups/catalog\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
    ))
    .await;
    let bucket = Bucket::at(
        &endpoint,
        "backups",
        "auto",
        &BucketCredentials {
            access_key_id: "id".into(),
            secret_access_key: "secret".into(),
        },
    )
    .unwrap();

    assert!(bucket.read(&Path::from("catalog")).await.is_err());
    assert!(asked.try_recv().is_ok());
    assert!(followed.try_recv().is_err());
}

#[tokio::test]
async fn a_refused_key_shows_one_sentence_and_none_of_the_provider_body() {
    let body = "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Error><Code>SignatureDoesNotMatch</Code><StringToSign>AWS4-HMAC-SHA256 account.r2.cloudflarestorage.com</StringToSign></Error>";
    let (endpoint, _asked) = answering(format!(
        "HTTP/1.1 403 Forbidden\r\ncontent-type: application/xml\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    ))
    .await;
    let bucket = Bucket::at(
        &endpoint,
        "backups",
        "auto",
        &BucketCredentials {
            access_key_id: "id".into(),
            secret_access_key: "wrong".into(),
        },
    )
    .unwrap();

    let refused = bucket.read(&key_copy_key()).await.unwrap_err();
    assert!(matches!(refused, BucketError::Refused));
    assert_eq!(refused.to_string(), "The bucket refused this key.");
}

#[test]
fn a_bucket_opens_only_on_https() {
    let credentials = BucketCredentials {
        access_key_id: "id".into(),
        secret_access_key: "secret".into(),
    };
    assert!(matches!(
        Bucket::open(
            &"http://account.r2.cloudflarestorage.com".parse().unwrap(),
            "backups",
            "auto",
            &credentials,
        ),
        Err(BucketError::Insecure(_))
    ));
}
