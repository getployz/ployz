//! Reads [`HostPosture`] from the host's files. It only reads files: it runs no program
//! and writes nothing, so a slow or broken OS tool can't hang it.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    net::IpAddr,
    path::{Path, PathBuf},
    time::Duration,
};

use ployz_core::{HostPosture, Listener, Protocol};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::proc_net;

const READ_INTERVAL: Duration = Duration::from_secs(300);

/// This host's posture, read now and every [`READ_INTERVAL`] until `shutdown`, and
/// changed only when a reading [`HostPosture::republishes`].
#[must_use]
pub fn watch(shutdown: CancellationToken) -> watch::Receiver<Option<HostPosture>> {
    let (published, receiver) = watch::channel::<Option<HostPosture>>(None);
    tokio::spawn(async move {
        loop {
            if let Ok(read) = tokio::task::spawn_blocking(|| observe_under(Path::new("/"))).await {
                published.send_if_modified(|published| {
                    if published
                        .as_ref()
                        .is_some_and(|published| !published.republishes(&read))
                    {
                        return false;
                    }
                    *published = Some(read);
                    true
                });
            }
            tokio::select! {
                () = tokio::time::sleep(READ_INTERVAL) => {}
                () = shutdown.cancelled() => return,
            }
        }
    });
    receiver
}

/// The posture of the host whose `/` is `root`.
fn observe_under(root: &Path) -> HostPosture {
    let meminfo = fs::read_to_string(root.join("proc/meminfo")).ok();
    let swap = |key| meminfo.as_deref().and_then(|text| meminfo_bytes(text, key));
    HostPosture {
        swap_total_bytes: swap("SwapTotal:"),
        swap_free_bytes: swap("SwapFree:"),
        reboot_required: reboot_required(root),
        automatic_updates: automatic_updates(root),
        ssh_password_auth: ssh_password_auth(root),
        public_listeners: public_listeners(root),
    }
}

fn meminfo_bytes(meminfo: &str, key: &str) -> Option<u64> {
    meminfo.lines().find_map(|line| {
        let kib = line.strip_prefix(key)?.split_whitespace().next()?;
        kib.parse::<u64>().ok()?.checked_mul(1024)
    })
}

fn exists(path: impl AsRef<Path>) -> Option<bool> {
    path.as_ref().try_exists().ok()
}

/// Debian and Ubuntu's kernel and package hooks write `reboot-required`. Its absence
/// claims no reboot only on a host that has one of those hooks.
fn reboot_required(root: &Path) -> Option<bool> {
    if exists(root.join("var/run/reboot-required"))? {
        return Some(true);
    }
    let hooked = [
        "etc/kernel/postinst.d/update-notifier",
        "etc/kernel/postinst.d/unattended-upgrades",
        "usr/share/update-notifier/notify-reboot-required",
    ]
    .iter()
    .any(|hook| exists(root.join(hook)) == Some(true));
    hooked.then_some(false)
}

fn automatic_updates(root: &Path) -> Option<bool> {
    if exists(root.join("etc/apt"))? {
        return apt_upgrades(root);
    }
    if exists(root.join("etc/dnf"))? {
        return dnf_automatic(root);
    }
    None
}

/// `unattended-upgrades` installs updates when it is installed, its timer is enabled and
/// apt's `APT::Periodic` settings run it.
fn apt_upgrades(root: &Path) -> Option<bool> {
    let mut settings = BTreeMap::new();
    for file in apt_config_files(root)? {
        apt_settings(&fs::read_to_string(file).ok()?, &mut settings);
    }
    let on = |key: &str| {
        settings
            .get(key)
            .is_some_and(|value| !value.is_empty() && value != "0")
    };
    let periodic = settings
        .get("apt::periodic::enable")
        .is_none_or(|value| value != "0");
    Some(
        periodic
            && on("apt::periodic::unattended-upgrade")
            && exists(root.join("usr/bin/unattended-upgrade"))?
            && timer_enabled(root, "apt-daily-upgrade.timer")?,
    )
}

/// What apt reads, in its order: `apt.conf.d` by name, then `apt.conf`. apt skips a part
/// with a character outside `[A-Za-z0-9_.-]` or an extension other than `.conf`, such as
/// a package manager's `.dpkg-old` or `.ucf-dist` copy.
fn apt_config_files(root: &Path) -> Option<Vec<PathBuf>> {
    let parts = root.join("etc/apt/apt.conf.d");
    let mut files = match fs::read_dir(&parts) {
        Ok(entries) => entries
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<io::Result<Vec<_>>>()
            .ok()?
            .into_iter()
            .filter_map(|name| name.into_string().ok())
            .filter(|name| {
                name.chars()
                    .all(|char| char.is_ascii_alphanumeric() || "_.-".contains(char))
                    && (!name.contains('.') || name.ends_with(".conf"))
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|name| parts.join(name))
            .collect(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(_) => return None,
    };
    let main = root.join("etc/apt/apt.conf");
    if exists(&main)? {
        files.push(main);
    }
    Some(files)
}

/// Adds each `key "value";` in `text`, apt's configuration syntax, to `settings` under
/// its full lowercase key, so a later file overrides an earlier one. Scopes such as
/// `APT { Periodic { ... }; };` prefix the keys inside them.
fn apt_settings(text: &str, settings: &mut BTreeMap<String, String>) {
    let mut scopes: Vec<String> = Vec::new();
    let mut tokens = apt_tokens(text).into_iter().peekable();
    while let Some(token) = tokens.next() {
        match token {
            AptToken::Close => {
                scopes.pop();
            }
            AptToken::Word(word) => {
                let word = word.to_ascii_lowercase();
                let key = match scopes.last() {
                    Some(scope) => format!("{scope}::{word}"),
                    None => word,
                };
                match tokens.peek() {
                    Some(AptToken::Open) => {
                        tokens.next();
                        scopes.push(key);
                    }
                    Some(AptToken::Value(_)) => {
                        let Some(AptToken::Value(value)) = tokens.next() else {
                            unreachable!("peeked a value");
                        };
                        if tokens.peek() == Some(&AptToken::Open) {
                            tokens.next();
                            scopes.push(key);
                        } else {
                            settings.insert(key, value);
                        }
                    }
                    _ => {}
                }
            }
            AptToken::Open | AptToken::Value(_) | AptToken::End => {}
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
enum AptToken {
    Word(String),
    Value(String),
    Open,
    Close,
    End,
}

fn apt_tokens(text: &str) -> Vec<AptToken> {
    let mut tokens = Vec::new();
    let mut chars = text.chars().peekable();
    let mut line_start = true;
    while let Some(char) = chars.next() {
        match char {
            '\n' => {
                line_start = true;
                continue;
            }
            char if char.is_whitespace() => continue,
            '#' if line_start => skip_line(&mut chars),
            '/' if chars.peek() == Some(&'/') => skip_line(&mut chars),
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut last = '\0';
                for char in chars.by_ref() {
                    if last == '*' && char == '/' {
                        break;
                    }
                    last = char;
                }
            }
            '{' => tokens.push(AptToken::Open),
            '}' => tokens.push(AptToken::Close),
            ';' => tokens.push(AptToken::End),
            '"' => tokens.push(AptToken::Value(
                chars.by_ref().take_while(|char| *char != '"').collect(),
            )),
            char => {
                let mut word = String::from(char);
                while let Some(&next) = chars.peek() {
                    if next.is_whitespace() || "{};\"".contains(next) {
                        break;
                    }
                    word.push(next);
                    chars.next();
                }
                tokens.push(AptToken::Word(word));
            }
        }
        line_start = false;
    }
    tokens
}

fn skip_line(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    while chars.next_if(|char| *char != '\n').is_some() {}
}

/// `dnf-automatic-install.timer` always installs; `dnf-automatic.timer` and
/// `dnf5-automatic.timer` install only when their config sets `apply_updates`.
fn dnf_automatic(root: &Path) -> Option<bool> {
    if timer_enabled(root, "dnf-automatic-install.timer")? {
        return Some(true);
    }
    let applies = |configs: &[&str]| -> Option<bool> {
        let mut applies = false;
        for config in configs {
            match fs::read_to_string(root.join(config)) {
                Ok(text) => {
                    if let Some(value) = ini_value(&text, "commands", "apply_updates") {
                        applies = matches!(
                            value.to_ascii_lowercase().as_str(),
                            "yes" | "true" | "1" | "on"
                        );
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(_) => return None,
            }
        }
        Some(applies)
    };
    if timer_enabled(root, "dnf-automatic.timer")? && applies(&["etc/dnf/automatic.conf"])? {
        return Some(true);
    }
    if timer_enabled(root, "dnf5-automatic.timer")?
        && applies(&[
            "usr/share/dnf5/dnf5-plugins/automatic.conf",
            "etc/dnf/dnf5-plugins/automatic.conf",
        ])?
    {
        return Some(true);
    }
    Some(false)
}

fn ini_value<'text>(text: &'text str, section: &str, key: &str) -> Option<&'text str> {
    let mut in_section = false;
    let mut found = None;
    for line in text.lines().map(str::trim) {
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|line| line.strip_suffix(']'))
        {
            in_section = name.trim() == section;
        } else if in_section
            && let Some((name, value)) = line.split_once('=')
            && name.trim() == key
        {
            found = Some(value.trim());
        }
    }
    found
}

/// Whether systemd starts `timer` with `timers.target`: a wants link and no mask.
fn timer_enabled(root: &Path, timer: &str) -> Option<bool> {
    let mask = root.join("etc/systemd/system").join(timer);
    if fs::read_link(&mask).is_ok_and(|target| target == Path::new("/dev/null")) {
        return Some(false);
    }
    let mut wanted = false;
    for dir in [
        "etc/systemd/system",
        "usr/lib/systemd/system",
        "lib/systemd/system",
    ] {
        wanted |= exists(root.join(dir).join("timers.target.wants").join(timer))?;
    }
    Some(wanted)
}

/// sshd takes the first value it reads for a keyword. A `Match` block's settings apply
/// only to some logins, so this reads the value outside them, and with none, sshd's
/// default: yes.
fn ssh_password_auth(root: &Path) -> Option<bool> {
    match sshd_password_auth(root, &root.join("etc/ssh/sshd_config"), 0) {
        Ok(Some(set)) => Some(set),
        Ok(None) => Some(true),
        Err(Unknown) => None,
    }
}

/// A config this read can't settle: unreadable, too deeply included, or a value sshd
/// may read differently.
struct Unknown;

const SSHD_INCLUDE_DEPTH: u8 = 16;

fn sshd_password_auth(root: &Path, file: &Path, depth: u8) -> Result<Option<bool>, Unknown> {
    if depth > SSHD_INCLUDE_DEPTH {
        return Err(Unknown);
    }
    let text = fs::read_to_string(file).map_err(|_| Unknown)?;
    let mut in_match = false;
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (keyword, args) = line
            .split_once(|char: char| char.is_whitespace() || char == '=')
            .unwrap_or((line, ""));
        let args = args.trim_start_matches(|char: char| char.is_whitespace() || char == '=');
        match keyword.to_ascii_lowercase().as_str() {
            // `Match all` ends a block; a Match in an included file ends with that file.
            "match" => in_match = !args.trim().eq_ignore_ascii_case("all"),
            _ if in_match => {}
            "include" => {
                for pattern in args.split_whitespace() {
                    for included in sshd_include(root, pattern)? {
                        if let Some(set) = sshd_password_auth(root, &included, depth + 1)? {
                            return Ok(Some(set));
                        }
                    }
                }
            }
            "passwordauthentication" => {
                return match args.trim().to_ascii_lowercase().as_str() {
                    "yes" => Ok(Some(true)),
                    "no" => Ok(Some(false)),
                    _ => Err(Unknown),
                };
            }
            _ => {}
        }
    }
    Ok(None)
}

/// The files an `Include` names, sorted as sshd's glob sorts them. A relative pattern is
/// under `/etc/ssh`. A wildcard is read only in the last component.
fn sshd_include(root: &Path, pattern: &str) -> Result<Vec<PathBuf>, Unknown> {
    let path = match pattern.strip_prefix('/') {
        Some(absolute) => root.join(absolute),
        None => root.join("etc/ssh").join(pattern),
    };
    let wild = |text: &str| text.contains(['*', '?', '[']);
    let (Some(dir), Some(name)) = (
        path.parent(),
        path.file_name().and_then(|name| name.to_str()),
    ) else {
        return Err(Unknown);
    };
    if wild(&dir.to_string_lossy()) || name.contains('[') {
        return Err(Unknown);
    }
    if !wild(name) {
        return Ok(if exists(&path).ok_or(Unknown)? {
            vec![path]
        } else {
            Vec::new()
        });
    }
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(Unknown),
    };
    let mut names = entries
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<io::Result<Vec<_>>>()
        .map_err(|_| Unknown)?
        .into_iter()
        .filter_map(|name| name.into_string().ok())
        .filter(|candidate| !candidate.starts_with('.') && glob_matches(name, candidate))
        .collect::<Vec<_>>();
    names.sort();
    Ok(names.into_iter().map(|name| dir.join(name)).collect())
}

fn glob_matches(pattern: &str, name: &str) -> bool {
    match (pattern.chars().next(), name.chars().next()) {
        (None, None) => true,
        (Some('*'), _) => {
            glob_matches(&pattern[1..], name)
                || name
                    .chars()
                    .next()
                    .is_some_and(|char| glob_matches(pattern, &name[char.len_utf8()..]))
        }
        (Some('?'), Some(char)) => glob_matches(&pattern[1..], &name[char.len_utf8()..]),
        (Some(want), Some(char)) if want == char => {
            glob_matches(&pattern[want.len_utf8()..], &name[char.len_utf8()..])
        }
        _ => false,
    }
}

const TCP_LISTEN: &str = "0A";
/// The state the kernel prints for a UDP socket bound and not connected.
const UDP_UNCONNECTED: &str = "07";

fn public_listeners(root: &Path) -> Option<BTreeSet<Listener>> {
    let net = root.join("proc/net");
    let table = |name: &str, optional: bool| match fs::read_to_string(net.join(name)) {
        Ok(text) => Some(text),
        // A kernel without IPv6 has no `tcp6` or `udp6`.
        Err(error) if optional && error.kind() == io::ErrorKind::NotFound => Some(String::new()),
        Err(_) => None,
    };
    let tables = [
        (Protocol::Tcp, table("tcp", false)?),
        (Protocol::Tcp, table("tcp6", true)?),
        (Protocol::Udp, table("udp", false)?),
        (Protocol::Udp, table("udp6", true)?),
    ];
    Some(
        tables
            .iter()
            .flat_map(|(protocol, text)| {
                proc_net::sockets(text)
                    .filter(|socket| match protocol {
                        Protocol::Tcp => socket.state == TCP_LISTEN,
                        Protocol::Udp | Protocol::Unrecognized => {
                            socket.state == UDP_UNCONNECTED && socket.remote_port == 0
                        }
                    })
                    .filter(|socket| proc_net::address(socket.local).is_some_and(is_public))
                    .map(|socket| Listener {
                        protocol: *protocol,
                        port: socket.port,
                    })
            })
            .collect(),
    )
}

/// Whether a socket bound to `ip` takes connections from the internet: it is bound to
/// every address or to one outside loopback, private, link-local, shared (100.64/10,
/// as Tailscale uses), multicast and unique local ranges, which hold the mesh.
fn is_public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let shared = ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64;
            ip.is_unspecified()
                || !(ip.is_loopback()
                    || ip.is_private()
                    || ip.is_link_local()
                    || ip.is_multicast()
                    || ip.is_broadcast()
                    || shared)
        }
        IpAddr::V6(ip) => {
            ip.is_unspecified()
                || !(ip.is_loopback()
                    || ip.is_unique_local()
                    || ip.is_unicast_link_local()
                    || ip.is_multicast())
        }
    }
}

#[cfg(test)]
#[path = "host_posture_tests.rs"]
mod tests;
