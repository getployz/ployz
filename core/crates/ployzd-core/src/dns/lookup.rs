//! Ask this Server's own nameservers for one name, seeing the names an answer passed through.

use std::{io, net::SocketAddr, path::Path, time::Duration};

use hickory_server::proto::{
    op::{Message, Query, ResponseCode},
    rr::{Name, RecordType},
};

use super::forward::{forward_tcp, forward_udp, nameservers_from_resolv_conf};

/// How long one nameserver has to answer, and how often each is asked.
const ANSWER: Duration = Duration::from_secs(3);
const ROUNDS: usize = 2;

pub(crate) fn nameservers(resolv_conf: &Path) -> io::Result<Vec<SocketAddr>> {
    let text = std::fs::read_to_string(resolv_conf)?;
    Ok(nameservers_from_resolv_conf(
        &text,
        std::net::Ipv4Addr::UNSPECIFIED,
    ))
}

/// The answer to `name`'s records of `kind`, from the first of `nameservers` that gives one.
///
/// # Errors
/// Returns when none answers in time, or the name doesn't exist.
pub(crate) async fn ask(
    nameservers: &[SocketAddr],
    name: &Name,
    kind: RecordType,
) -> io::Result<Message> {
    let mut last = io::Error::other("this Server names no DNS server");
    for upstream in nameservers.iter().cycle().take(nameservers.len() * ROUNDS) {
        let answer = tokio::time::timeout(ANSWER, ask_one(*upstream, name, kind))
            .await
            .unwrap_or_else(|_| {
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("DNS server {upstream} did not answer"),
                ))
            });
        match answer {
            Ok(message) => {
                let code = message.metadata.response_code;
                if code == ResponseCode::NoError {
                    return Ok(message);
                }
                if code == ResponseCode::NXDomain {
                    let missing = format!("{name} does not exist");
                    return Err(io::Error::new(io::ErrorKind::NotFound, missing));
                }
                last = io::Error::other(format!("DNS server {upstream} answered {code}"));
            }
            Err(error) => last = error,
        }
    }
    Err(last)
}

async fn ask_one(upstream: SocketAddr, name: &Name, kind: RecordType) -> io::Result<Message> {
    let mut message = Message::query();
    message.metadata.id = fastrand::u16(..);
    message.metadata.recursion_desired = true;
    message.add_query(Query::query(name.clone(), kind));
    let request = message.to_vec().map_err(io::Error::other)?;
    let mut answer = forward_udp(&request, upstream).await?;
    if answer.metadata.truncation {
        answer = forward_tcp(&request, upstream).await?;
    }
    if answer.metadata.id != message.metadata.id || answer.queries != message.queries {
        return Err(io::Error::other(format!(
            "DNS server {upstream} answered another question"
        )));
    }
    Ok(answer)
}
