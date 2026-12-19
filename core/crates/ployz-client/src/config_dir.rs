use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug)]
pub struct ConfigDir<'a>(&'a Path);

impl<'a> ConfigDir<'a> {
    #[must_use]
    pub fn new(config: &'a Path) -> Self {
        Self(config)
    }

    /// The agent login.
    #[must_use]
    pub fn agent_login(self) -> PathBuf {
        self.0.with_file_name("agent.json")
    }

    /// The Cloud sign-in.
    #[must_use]
    pub fn cloud(self) -> PathBuf {
        self.0.with_file_name("cloud.json")
    }

    #[must_use]
    pub fn device_key(self) -> PathBuf {
        self.0.with_file_name("device.key")
    }

    #[must_use]
    pub fn device_request_key(self) -> PathBuf {
        self.0.with_file_name("device-request.key")
    }

    /// The sealing key an earlier release's in-process Config Store wrote.
    #[must_use]
    pub fn store_key(self) -> PathBuf {
        self.0.with_file_name("store.key")
    }

    /// The Cluster Sealing public keys this computer pinned, by Organization.
    #[must_use]
    pub fn sealing_keys(self) -> PathBuf {
        self.0.with_file_name("sealing-keys.json")
    }

    #[must_use]
    pub fn sealing_key_copies(self) -> PathBuf {
        self.0.with_file_name("sealing-key-copies.json")
    }

    #[must_use]
    pub fn recovery_copies(self) -> PathBuf {
        self.0.with_file_name("recovery-copies.json")
    }

    /// The Servers each context's entry last listed.
    #[must_use]
    pub fn peers(self) -> PathBuf {
        self.0.with_file_name("peers.json")
    }

    /// The links from directories to Projects and Environments.
    #[must_use]
    pub fn links(self) -> PathBuf {
        self.0.with_file_name("links.json")
    }

    /// The cache of published Cloud facts.
    #[must_use]
    pub fn published(self) -> PathBuf {
        self.0.with_file_name("published")
    }

    #[must_use]
    pub fn pending_steps(self) -> PathBuf {
        self.0.with_file_name("pending-steps")
    }

    /// The digest of each Sealed value this computer sealed, one per line.
    #[must_use]
    pub fn sealed_here(self) -> PathBuf {
        self.0.with_file_name("sealed-here")
    }

    /// The changes staged for each Environment without Ployz Cloud, one Patch file each.
    #[must_use]
    pub fn patches(self) -> PathBuf {
        self.0.with_file_name("patches")
    }

    /// Whether this computer keeps Ployz state here: the config, or a file beside it.
    #[must_use]
    pub fn kept(self) -> bool {
        [
            self.0.to_owned(),
            self.agent_login(),
            self.cloud(),
            self.device_key(),
            self.device_request_key(),
            self.store_key(),
            self.sealing_keys(),
            self.links(),
            self.published(),
            self.pending_steps(),
            self.patches(),
            self.sealed_here(),
        ]
        .iter()
        .any(|path| path.try_exists().is_ok_and(|exists| exists))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_file_sits_beside_the_config_under_its_name() {
        let config = Path::new("/home/ada/.ployz/config.toml");
        let dir = ConfigDir::new(config);
        let files = [
            (dir.agent_login(), "agent.json"),
            (dir.cloud(), "cloud.json"),
            (dir.device_key(), "device.key"),
            (dir.device_request_key(), "device-request.key"),
            (dir.store_key(), "store.key"),
            (dir.sealing_keys(), "sealing-keys.json"),
            (dir.recovery_copies(), "recovery-copies.json"),
            (dir.links(), "links.json"),
            (dir.published(), "published"),
            (dir.pending_steps(), "pending-steps"),
            (dir.patches(), "patches"),
            (dir.sealed_here(), "sealed-here"),
        ];
        for (path, name) in files {
            assert_eq!(path, Path::new("/home/ada/.ployz").join(name));
        }
    }
}
