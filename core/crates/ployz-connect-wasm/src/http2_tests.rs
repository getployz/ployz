use super::{Io, builder};
use bytes::Bytes;
use http_body_util::Empty;
use std::future::Future;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, DuplexStream};

#[derive(Clone, Copy)]
struct Spawn;

impl<F: Future<Output = ()> + Send + 'static> hyper::rt::Executor<F> for Spawn {
    fn execute(&self, future: F) {
        tokio::spawn(future);
    }
}

const DATA: u8 = 0x0;
const HEADERS: u8 = 0x1;
const SETTINGS: u8 = 0x4;
const PING: u8 = 0x6;
const GOAWAY: u8 = 0x7;
const ACK: u8 = 0x1;
const END_STREAM_AND_HEADERS: u8 = 0x5;
/// HPACK's static table entry 8, `:status: 200`.
const STATUS_200: u8 = 0x88;
/// DATA frames still in flight on each stream after the client is done with it.
const LATE_FRAMES: usize = 64;
/// More finished streams than h2's default cap of 1024 resets of its own, one per stream,
/// as a tab that cancels many log streams over its life does.
const ROUNDS: usize = 1100;

async fn frame(io: &mut DuplexStream, kind: u8, flags: u8, stream: u32, payload: &[u8]) {
    let length = u32::try_from(payload.len()).unwrap().to_be_bytes();
    let mut bytes = vec![length[1], length[2], length[3], kind, flags];
    bytes.extend_from_slice(&stream.to_be_bytes());
    bytes.extend_from_slice(payload);
    io.write_all(&bytes).await.unwrap();
}

/// Answers each request with an empty 200, then sends a burst of DATA frames on that
/// finished stream, as a Machine's frames still in flight when a browser cancels a log
/// stream arrive. Says each time the client has read a burst, and when it hangs up.
async fn machine(mut io: DuplexStream, drained: tokio::sync::mpsc::UnboundedSender<bool>) {
    let mut preface = [0; 24];
    io.read_exact(&mut preface).await.unwrap();
    frame(&mut io, SETTINGS, 0, 0, &[]).await;
    let mut header = [0; 9];
    while io.read_exact(&mut header).await.is_ok() {
        let [l0, l1, l2, kind, flags, s0, s1, s2, s3] = header;
        let mut payload = vec![0; usize::from(l0) << 16 | usize::from(l1) << 8 | usize::from(l2)];
        io.read_exact(&mut payload).await.unwrap();
        let stream = u32::from_be_bytes([s0, s1, s2, s3]) & 0x7fff_ffff;
        match (kind, flags & ACK) {
            (SETTINGS, 0) => frame(&mut io, SETTINGS, ACK, 0, &[]).await,
            (HEADERS, _) => {
                frame(
                    &mut io,
                    HEADERS,
                    END_STREAM_AND_HEADERS,
                    stream,
                    &[STATUS_200],
                )
                .await;
                for _ in 0..LATE_FRAMES {
                    frame(&mut io, DATA, 0, stream, &[]).await;
                }
                frame(&mut io, PING, 0, 0, &[0; 8]).await;
            }
            (PING, ACK) => {
                let _sent = drained.send(true);
            }
            (GOAWAY, _) => break,
            _ => {}
        }
    }
    let _sent = drained.send(false);
}

#[tokio::test]
async fn late_frames_on_finished_streams_keep_the_connection() {
    let (client, server) = tokio::io::duplex(1 << 20);
    let (drained, mut bursts) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(machine(server, drained));
    let (mut sender, connection) = builder(Spawn)
        .handshake::<_, Empty<Bytes>>(Io::new(client))
        .await
        .unwrap();
    tokio::spawn(connection);
    let request = || {
        http::Request::builder()
            .uri("http://ployz/")
            .body(Empty::new())
            .unwrap()
    };

    for round in 0..ROUNDS {
        let answer = sender.send_request(request()).await;
        assert_eq!(
            answer.map(|answer| answer.status()).ok(),
            Some(http::StatusCode::OK),
            "round {round}"
        );
        assert_eq!(
            bursts.recv().await,
            Some(true),
            "the client hung up after round {round}"
        );
    }
}
