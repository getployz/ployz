use super::*;

struct Host(tempfile::TempDir);

impl Host {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn file(&self, path: &str, contents: &str) -> &Self {
        let path = self.0.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
        self
    }

    fn link(&self, path: &str, target: &str) -> &Self {
        let path = self.0.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(target, path).unwrap();
        self
    }

    fn posture(&self) -> HostPosture {
        observe_under(self.0.path())
    }
}

#[test]
fn an_unreadable_host_claims_nothing() {
    assert_eq!(Host::new().posture(), HostPosture::default());
}

#[test]
fn swap_comes_from_meminfo_and_zero_swap_is_a_reading() {
    let host = Host::new();
    host.file(
        "proc/meminfo",
        "MemTotal:        2000000 kB\nSwapCached:            0 kB\nSwapTotal:       1048572 kB\nSwapFree:         524288 kB\n",
    );
    let posture = host.posture();
    assert_eq!(posture.swap_total_bytes, Some(1_048_572 * 1024));
    assert_eq!(posture.swap_free_bytes, Some(524_288 * 1024));

    host.file(
        "proc/meminfo",
        "SwapTotal:             0 kB\nSwapFree:              0 kB\n",
    );
    assert_eq!(host.posture().swap_total_bytes, Some(0));

    host.file("proc/meminfo", "MemTotal: 2000000 kB\n");
    assert_eq!(host.posture().swap_total_bytes, None);
}

#[test]
fn reboot_required_is_known_only_where_a_hook_writes_it() {
    let host = Host::new();
    assert_eq!(host.posture().reboot_required, None);
    host.file("etc/kernel/postinst.d/unattended-upgrades", "");
    assert_eq!(host.posture().reboot_required, Some(false));
    host.file(
        "var/run/reboot-required",
        "*** System restart required ***\n",
    );
    assert_eq!(host.posture().reboot_required, Some(true));
}

fn ubuntu_with_unattended_upgrades() -> Host {
    let host = Host::new();
    host.file(
        "etc/apt/apt.conf.d/20auto-upgrades",
        "APT::Periodic::Update-Package-Lists \"1\";\nAPT::Periodic::Unattended-Upgrade \"1\";\n",
    )
    .file("usr/bin/unattended-upgrade", "")
    .file(
        "etc/systemd/system/timers.target.wants/apt-daily-upgrade.timer",
        "",
    );
    host
}

#[test]
fn apt_upgrades_need_the_setting_the_program_and_the_timer() {
    assert_eq!(
        ubuntu_with_unattended_upgrades()
            .posture()
            .automatic_updates,
        Some(true)
    );

    let host = Host::new();
    host.file("etc/apt/apt.conf.d/70debconf", "// nothing periodic\n");
    assert_eq!(host.posture().automatic_updates, Some(false));

    let host = ubuntu_with_unattended_upgrades();
    host.file(
        "etc/apt/apt.conf.d/99off",
        "APT::Periodic::Unattended-Upgrade \"0\";\n",
    );
    assert_eq!(
        host.posture().automatic_updates,
        Some(false),
        "a later file wins"
    );

    let host = ubuntu_with_unattended_upgrades();
    host.file(
        "etc/apt/apt.conf.d/99off.dpkg-old",
        "APT::Periodic::Unattended-Upgrade \"0\";\n",
    );
    assert_eq!(
        host.posture().automatic_updates,
        Some(true),
        "apt skips a .dpkg-old copy"
    );

    let host = ubuntu_with_unattended_upgrades();
    host.link("etc/systemd/system/apt-daily-upgrade.timer", "/dev/null");
    assert_eq!(
        host.posture().automatic_updates,
        Some(false),
        "a masked timer never runs"
    );

    let host = ubuntu_with_unattended_upgrades();
    host.file(
        "etc/apt/apt.conf.d/99off",
        "APT::Periodic::Unattended-Upgrade 0;\n",
    );
    assert_eq!(
        host.posture().automatic_updates,
        Some(false),
        "an unquoted value counts"
    );

    let host = ubuntu_with_unattended_upgrades();
    host.file("etc/apt/apt.conf.d/99clear", "#clear APT::Periodic;\n");
    assert_eq!(
        host.posture().automatic_updates,
        None,
        "a #clear this read doesn't follow"
    );

    let host = ubuntu_with_unattended_upgrades();
    host.file(
        "etc/apt/apt.conf.d/99clear",
        "APT::Periodic::Unattended-Upgrade \"1\"; #clear APT::Periodic;\n",
    );
    assert_eq!(
        host.posture().automatic_updates,
        None,
        "a #clear after a setting"
    );

    let host = ubuntu_with_unattended_upgrades();
    host.file(
        "etc/apt/apt.conf.d/99note",
        "APT::Periodic::Verbose \"1\"; # a comment\n",
    );
    assert_eq!(
        host.posture().automatic_updates,
        Some(true),
        "a trailing # comment"
    );

    let host = ubuntu_with_unattended_upgrades();
    host.file("etc/apt/apt.conf", "APT { Periodic { Enable \"0\"; }; };\n");
    assert_eq!(
        host.posture().automatic_updates,
        Some(false),
        "Enable 0 stops every periodic job"
    );
}

#[test]
fn apt_reads_scoped_settings_and_skips_comments() {
    let mut settings = BTreeMap::new();
    apt_settings(
        "# a comment\n/* APT::Periodic::Unattended-Upgrade \"0\"; */\nDpkg::Note \"a \\\"{\\\" b\";\nAPT {\n  Periodic {\n    Unattended-Upgrade \"7\"; // weekly\n  };\n};\nUnattended-Upgrade::Origins-Pattern { \"origin=Debian\"; };\n",
        &mut settings,
    );
    assert_eq!(
        settings
            .get("apt::periodic::unattended-upgrade")
            .map(String::as_str),
        Some("7")
    );
}

#[test]
fn dnf_automatic_installs_only_through_its_install_timer_or_apply_updates() {
    let host = Host::new();
    host.file("etc/dnf/dnf.conf", "[main]\n");
    assert_eq!(host.posture().automatic_updates, Some(false));

    host.file(
        "etc/systemd/system/timers.target.wants/dnf-automatic.timer",
        "",
    )
    .file("etc/dnf/automatic.conf", "[commands]\napply_updates = no\n");
    assert_eq!(
        host.posture().automatic_updates,
        Some(false),
        "it only downloads"
    );

    host.file(
        "etc/dnf/automatic.conf",
        "[commands]\napply_updates = yes\n",
    );
    assert_eq!(host.posture().automatic_updates, Some(true));

    let host = Host::new();
    host.file("etc/dnf/dnf.conf", "").file(
        "run/systemd/system/timers.target.wants/dnf-automatic-install.timer",
        "",
    );
    assert_eq!(
        host.posture().automatic_updates,
        Some(true),
        "enabled for this boot only"
    );

    let host = Host::new();
    host.file("etc/dnf/dnf.conf", "").file(
        "etc/systemd/system/timers.target.wants/dnf-automatic-install.timer",
        "",
    );
    assert_eq!(host.posture().automatic_updates, Some(true));
}

#[test]
fn sshd_takes_its_first_global_password_setting() {
    let host = Host::new();
    assert_eq!(host.posture().ssh_password_auth, None, "no sshd_config");

    host.file("etc/ssh/sshd_config", "Port 22\n");
    assert_eq!(
        host.posture().ssh_password_auth,
        Some(true),
        "sshd defaults to yes"
    );

    host.file(
        "etc/ssh/sshd_config",
        "Include /etc/ssh/sshd_config.d/*.conf\nPasswordAuthentication yes\n",
    )
    .file(
        "etc/ssh/sshd_config.d/50-cloud-init.conf",
        "PasswordAuthentication no\n",
    );
    assert_eq!(
        host.posture().ssh_password_auth,
        Some(false),
        "an earlier include wins"
    );

    host.file(
        "etc/ssh/sshd_config.d/10-first.conf",
        "passwordauthentication=yes\n",
    );
    assert_eq!(
        host.posture().ssh_password_auth,
        Some(true),
        "includes read in name order"
    );

    host.file("etc/ssh/sshd_config.d/10-first.conf", "")
        .file(
            "etc/ssh/sshd_config.d/50-cloud-init.conf.bak",
            "PasswordAuthentication yes\n",
        )
        .file(
            "etc/ssh/sshd_config.d/40-match.conf",
            "Match User deploy\n  PasswordAuthentication yes\n",
        );
    assert_eq!(
        host.posture().ssh_password_auth,
        Some(false),
        "a Match block and a file outside the glob don't count"
    );

    host.file(
        "etc/ssh/sshd_config",
        "PasswordAuthentication without-password\n",
    );
    assert_eq!(
        host.posture().ssh_password_auth,
        None,
        "a value sshd may read differently"
    );

    host.file(
        "etc/ssh/sshd_config",
        "Include \"/etc/ssh/sshd_config.d/*.conf\"\n",
    );
    assert_eq!(host.posture().ssh_password_auth, None, "a quoted path");
}

#[test]
fn sshd_counts_a_password_typed_into_pam() {
    let host = Host::new();
    host.file(
        "etc/ssh/sshd_config",
        "PasswordAuthentication no\nUsePAM yes\n",
    );
    assert_eq!(
        host.posture().ssh_password_auth,
        Some(true),
        "keyboard-interactive defaults to yes"
    );

    host.file(
        "etc/ssh/sshd_config",
        "PasswordAuthentication no\nChallengeResponseAuthentication no\nUsePAM yes\n",
    );
    assert_eq!(host.posture().ssh_password_auth, Some(false));

    host.file(
        "etc/ssh/sshd_config",
        "AuthenticationMethods publickey,password\n",
    );
    assert_eq!(host.posture().ssh_password_auth, None);
}

#[test]
fn sshd_returns_to_global_settings_after_match_all() {
    let host = Host::new();
    host.file(
        "etc/ssh/sshd_config",
        "Match Address 10.0.0.0/8\n  PasswordAuthentication yes\nMatch all\nPasswordAuthentication no\n",
    );
    assert_eq!(host.posture().ssh_password_auth, Some(false));
}

const TCP: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 00000000:0016 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 1 1 0 100 0 0 10 0\n\
   1: 0100007F:0CEA 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 2 1 0 100 0 0 10 0\n\
   2: 0100000A:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 3 1 0 100 0 0 10 0\n\
   3: 4C4227CB:01BB 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 4 1 0 100 0 0 10 0\n\
   4: 4C4227CB:01BB 0A010002:C350 01 00000000:00000000 00:00000000 00000000     0        0 5 1 0 100 0 0 10 0\n";
const TCP6: &str = "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 00000000000000000000000000000000:0050 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 6 1 0 100 0 0 10 0\n\
   1: 0000CCFD000000000000000001000000:0BB8 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 7 1 0 100 0 0 10 0\n";
const UDP: &str = "   sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode ref pointer drops\n\
  0: 00000000:01F4 00000000:0000 07 00000000:00000000 00:00000000 00000000     0        0 8 2 0 0\n\
  3: 00000000:CA6C 00000000:0000 07 00000000:00000000 00:00000000 00000000     0        0 11 2 0 0\n\
  4: 00000000:0000 00000000:0000 07 00000000:00000000 00:00000000 00000000     0        0 12 2 0 0\n\
  1: 3500007F:0035 00000000:0000 07 00000000:00000000 00:00000000 00000000     0        0 9 2 0 0\n\
  2: 00000000:A1B2 08080808:0035 01 00000000:00000000 00:00000000 00000000     0        0 10 2 0 0\n";

#[test]
fn public_listeners_are_wildcard_or_public_binds() {
    let host = Host::new();
    host.file("proc/net/tcp", TCP)
        .file("proc/net/tcp6", TCP6)
        .file("proc/net/udp", UDP);
    let listener = |protocol, port| Listener { protocol, port };
    assert_eq!(
        host.posture().public_listeners,
        Some(BTreeSet::from([
            listener(Protocol::Tcp, 22),
            listener(Protocol::Tcp, 80),
            listener(Protocol::Tcp, 443),
            listener(Protocol::Udp, 500),
        ])),
        "loopback, private, mesh, connected, unbound and client-range UDP sockets are left out"
    );
}

#[test]
fn listeners_need_both_ipv4_tables() {
    let host = Host::new();
    host.file("proc/net/tcp", TCP);
    assert_eq!(host.posture().public_listeners, None);
}
