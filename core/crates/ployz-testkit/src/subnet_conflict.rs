use super::*;
use ployz_core::{
    MembershipObservation::{Conflict, Up},
    authority::Member,
};

#[tokio::test]
#[ignore = "informing: requires the privileged Ployz testkit image"]
async fn forget_restores_only_the_surviving_holder() -> Result<(), Box<dyn std::error::Error>> {
    let plan = ClusterPlan::new(&format!("l3-conflict-{}", std::process::id()), 4)?;
    let cluster = Cluster::create(plan)?;
    let timeout = Duration::from_secs(60);
    let a = cluster.initialize_entry().await?;
    let b = cluster.add_machine(0, 1, "entry-b").await?;
    for i in [0, 1] {
        cluster.wait_machine_count(i, 2, timeout).await?;
    }

    // Get both approvals against the same roster before either confirmation publishes.
    let admit = async |entry, target, name: &str| {
        let endpoints = vec![cluster.endpoint(target)?];
        let token = cluster.machine_token(target, endpoints).await?;
        cluster.register_machine(entry, name, token).await
    };
    let ax = admit(0, 2, "holder-x").await?;
    let by = admit(1, 3, "holder-y").await?;
    let x = &ax.registration.assigned_machine;
    let y = &by.registration.assigned_machine;
    assert_eq!(x.subnet, y.subnet);
    assert_ne!(x.id, y.id);
    assert_ne!(x.public_key, y.public_key);
    assert_ne!(x.waypost_key, y.waypost_key);
    for (entry, holder) in [(&a, x), (&b, y)] {
        let grant = holder.join_approval.as_ref().unwrap().open().unwrap();
        assert_eq!(grant.admitting_machines, [entry.id]);
        assert_eq!(Member::from(&grant.machine), Member::from(holder));
    }

    let nodes = [&a, &b, x, y];
    let node = |i: usize| *nodes.get(i).expect("one of the four test Servers");
    let routes = |i: usize, active: &[usize]| {
        let wg = cluster.wireguard_dump(i).expect("live WireGuard interface");
        assert_eq!(wg.public_key, node(i).public_key.to_string());
        let mut expected = active.iter().copied().filter(|&j| j != i).map(|j| node(j));
        wg.peers.len() == expected.clone().count()
            && expected.all(|node| {
                let subnet = node.subnet.to_string();
                let management = format!("{}/128", node.management_address().0);
                wg.peers.iter().any(|peer| {
                    peer.public_key == node.public_key.to_string()
                        && peer.allowed_ips.len() == 2
                        && peer.allowed_ips.contains(&subnet)
                        && peer.allowed_ips.contains(&management)
                })
            })
    };
    let list = async |i| -> Result<_, TestkitError> {
        Ok(response(cluster.machine_list_reply(i).await?)?.decode::<op::ListMachines>()?)
    };
    let check = async |visible: &[usize], active: &[usize], disputed: &[usize]| {
        for &i in visible {
            let reply = list(i).await.map_err(|e| format!("Server {i}: {e}"))?;
            let assignments = reply.enrollment.ok_or("no enrollment")?.machines;
            let rows = reply.machines;
            let routed = routes(i, active);
            let assigned = active.iter().all(|&j| {
                assignments
                    .iter()
                    .any(|m| Member::from(m) == Member::from(node(j)))
            });
            let listed = active.iter().chain(disputed).all(|&j| {
                rows.iter().any(|row| {
                    let m = &row.machine;
                    Member::from(m) == Member::from(node(j))
                        && if disputed.contains(&j) {
                            row.membership == Conflict
                                && !row.invites_rpc()
                                && !m.accepts_services
                                && !m.accepts_builds
                                && !m.accepts_ingress
                        } else if visible.contains(&j) {
                            row.membership == Up
                        } else {
                            row.membership != Conflict
                        }
                })
            });
            if assignments.len() != active.len()
                || !assigned
                || rows.len() != active.len() + disputed.len()
                || !listed
                || !routed
            {
                let states = rows.iter().map(|r| &r.membership).collect::<Vec<_>>();
                return Err(format!(
                    "Server {i}: assigned={assigned}, routed={routed}, rows={states:?}"
                ));
            }
        }
        Ok(())
    };
    let isolated = async |i: usize| {
        let details = cluster.inspect(i).await.unwrap();
        assert_eq!(details.id, node(i).id);
        let reply = cluster.machine_list_reply(i).await.unwrap();
        let withdrawn = matches!(reply.decode_response().unwrap().body, RpcResponseBody::Error(e)
            if e.code == ployz_core::RpcErrorCode::Unavailable);
        if details.phase == LocalMachinePhase::Participating && withdrawn && routes(i, &[]) {
            Ok(())
        } else {
            Err(format!(
                "Server {i}: phase {:?}, withdrawn={withdrawn}",
                details.phase
            ))
        }
    };

    let enroll = async |target, approval: &Admission| {
        let request = join_request(&approval.registration, cluster.device());
        cluster.join(target, request).await.unwrap().unwrap()
    };
    let cx = enroll(2, &ax).await;
    let cy = enroll(3, &by).await;
    // Keep A/X and B/Y apart until each side is serving its own assignment.
    let partition = |action: &str| -> Result<(), TestkitError> {
        for i in 0..4 {
            for j in (0..4).filter(|j| j % 2 != i % 2) {
                let ip = cluster.endpoint(j)?.0.ip();
                cluster.machine_shell(i, &format!("iptables {action} OUTPUT -d {ip} -j DROP"))?;
            }
        }
        Ok(())
    };
    partition("-I")?;
    cluster.confirm(&ax, 2, Some(cx)).await?;
    cluster.confirm(&by, 3, Some(cy)).await?;
    let entries = [0, 1];
    let survivors = [0, 1, 2];
    poll_until(timeout, "both holders active separately", async || {
        check(&[0, 2], &survivors, &[]).await?;
        check(&[1, 3], &[0, 1, 3], &[]).await
    })
    .await?;

    partition("-D")?;
    poll_until(timeout, "both holders excluded after healing", async || {
        check(&entries, &entries, &[2, 3]).await?;
        isolated(2).await?;
        isolated(3).await
    })
    .await?;

    cluster.forget(0, y.id).await?;
    poll_until(timeout, "only X recovers after forgetting Y", async || {
        check(&survivors, &survivors, &[]).await?;
        isolated(3).await
    })
    .await?;
    cluster.teardown()?;
    Ok(())
}
