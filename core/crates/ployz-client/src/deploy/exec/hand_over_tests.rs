use super::*;
use ployz_core::{RpcRequestBody, RpcResponse, baton::VolumeMirror};

#[tokio::test(start_paused = true)]
async fn a_move_surfaces_the_failed_receive_instead_of_starting_it_again() {
    let to = MachineId::parse("b".repeat(32)).unwrap();
    let slot = SlotId::new(1);
    let (client, server) = crate::connect::test_support::rpc_client(move |call| async move {
        let RpcRequestBody::MirrorVolume(request) =
            call.into_inner().decode_request().unwrap().body
        else {
            panic!("expected a mirror request")
        };
        let (pulling, failure) = match request.ask {
            MirrorAsk::Pull { .. } => (Some("w-1-2".parse().unwrap()), "previous receive failed"),
            MirrorAsk::List => (None, "no space"),
            MirrorAsk::Start { .. } | MirrorAsk::Stop { .. } | MirrorAsk::Forget { .. } => {
                unreachable!()
            }
        };
        let answer = VolumeMirrors::Mirrors {
            mirrors: vec![VolumeMirror {
                to,
                slot,
                newest: None,
                copying: None,
                pulling,
                failure: Some(failure.into()),
                silent: None,
                size_bytes: None,
            }],
            usage: None,
            left: Vec::new(),
        };
        Ok(tonic::Response::new(
            RpcResponse::from(answer).encode().unwrap(),
        ))
    })
    .await;
    let hand_over = HandOver {
        from: MachineId::parse("a".repeat(32)).unwrap(),
        old_volume: "app-data".parse().unwrap(),
        new_volume: "app-data-2".parse().unwrap(),
        max_downtime_secs: 20,
        keep_mirror: false,
        prepare: None,
    };
    let result = tokio::time::timeout(
        Duration::from_secs(20),
        pull(&client, &hand_over, (to, slot), &CancellationToken::new()),
    )
    .await;
    server.abort();
    assert!(matches!(result, Ok(Err(Pulled::Failed(why))) if why == "no space"));
}
