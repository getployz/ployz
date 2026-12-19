use super::{grpc, log_frame};
use bytes::{BufMut as _, Bytes, BytesMut};
use http::{HeaderMap, HeaderValue, Uri, uri::PathAndQuery};
use http_body_util::StreamBody;
use hyper::body::Frame;
use ployz_core::{
    LogBody, LogEntry, LogMetadata, LogOrigin, MachineId, MachineLogService, MachineName,
    OpaquePayload,
};
use prost::Message as _;
use std::convert::Infallible;
use tonic::codec::ProstCodec;

/// Five MiB of JSON, over tonic's 4 MiB default: a Container's spec carries Config bytes as
/// JSON numbers, so a 1 MiB Config nears that alone.
const LARGE: usize = 5 << 20;

#[tokio::test]
async fn an_answer_over_four_mebibytes_decodes() {
    let service = tower::service_fn(|_request: http::Request<tonic::body::Body>| async {
        let message = OpaquePayload::new(vec![b'1'; LARGE]).encode_to_vec();
        let mut framed = BytesMut::with_capacity(5 + message.len());
        framed.put_u8(0);
        framed.put_u32(u32::try_from(message.len()).unwrap());
        framed.put_slice(&message);
        let mut trailers = HeaderMap::new();
        trailers.insert("grpc-status", HeaderValue::from_static("0"));
        let frames: Vec<Result<Frame<Bytes>, Infallible>> = vec![
            Ok(Frame::data(framed.freeze())),
            Ok(Frame::trailers(trailers)),
        ];
        Ok::<_, Infallible>(
            http::Response::builder()
                .header("content-type", "application/grpc")
                .body(StreamBody::new(tokio_stream::iter(frames)))
                .unwrap(),
        )
    });
    let answer = grpc(service, Uri::from_static("http://ployz"))
        .unary(
            tonic::Request::new(OpaquePayload::new(b"{}".to_vec())),
            PathAndQuery::from_static("/ployz.rpc.v2.MachineRpc/ListContainers"),
            ProstCodec::<OpaquePayload, OpaquePayload>::default(),
        )
        .await
        .unwrap();
    assert_eq!(answer.into_inner().json.len(), LARGE);
}

fn entry(body: LogBody) -> LogEntry {
    LogEntry {
        metadata: LogMetadata {
            origin: LogOrigin::Machine {
                service: MachineLogService::Ployz,
            },
            machine_id: MachineId::parse("eeab687b417a4488945b2b335d5f856d").unwrap(),
            machine_name: MachineName::parse("machine-1").unwrap(),
        },
        timestamp_unix_nanos: 1_797_641_830_978_708_291,
        body,
    }
}

#[test]
fn log_frames_keep_every_nanosecond() {
    assert_eq!(
        log_frame(entry(LogBody::Stdout(b"ready\n".to_vec()))),
        Some(serde_json::json!({
            "metadata": {
                "origin": { "origin": "machine", "service": "ployz" },
                "machine_id": "eeab687b417a4488945b2b335d5f856d",
                "machine_name": "machine-1",
            },
            "timestamp_unix_nanos": "1797641830978708291",
            "stdout": "ready\n",
        }))
    );
    assert_eq!(log_frame(entry(LogBody::Heartbeat)), None);
}
