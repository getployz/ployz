use std::{
    collections::BTreeMap,
    fmt,
    fs::{self, File, OpenOptions},
    io::{self, Read},
    net::{IpAddr, Ipv6Addr, SocketAddr},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    str::FromStr,
};

use ployz_core::{
    MachineId, ManagementCapability, ManagementIdentity, RpcErrorCode,
    private_fs::{Durability, Existing, Replace, TempName, create_private_dir, replace_file},
};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use thiserror::Error;

use crate::coded::Coded;
use crate::shown::{ExistingPath, Label, Shown};

/// Where the Ployz config lives when `PLOYZ_CONFIG` names nowhere: under
/// `$XDG_CONFIG_HOME` when that is an absolute path, else `~/.config`.
#[must_use]
pub fn default_config_path() -> String {
    config_path_under(std::env::var_os("XDG_CONFIG_HOME").as_deref())
}

fn config_path_under(xdg_config_home: Option<&std::ffi::OsStr>) -> String {
    xdg_config_home
        .map(Path::new)
        .filter(|dir| dir.is_absolute())
        .map_or_else(
            || "~/.config/ployz/config.yaml".to_owned(),
            |dir| dir.join("ployz/config.yaml").display().to_string(),
        )
}

#[must_use]
pub fn expand_home(path: &Path) -> PathBuf {
    path.strip_prefix("~").map_or_else(
        |_| path.to_owned(),
        |suffix| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("~"))
                .join(suffix)
        },
    )
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    current_context: Option<String>,
    #[serde(default)]
    pub contexts: BTreeMap<String, Context>,
    #[serde(skip)]
    path: PathBuf,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RemovedContext {
    Current,
    Other,
}

fn none_if_empty(name: Option<String>) -> Option<String> {
    name.filter(|name| !name.is_empty())
}

impl Config {
    #[must_use]
    pub fn new(
        path: impl Into<PathBuf>,
        current_context: Option<String>,
        contexts: BTreeMap<String, Context>,
    ) -> Self {
        let mut config = Self {
            current_context: none_if_empty(current_context),
            contexts,
            path: path.into(),
        };
        config.drop_unknown_current();
        config
    }

    pub fn load(path: impl Into<PathBuf>) -> Result<Self, ConfigError> {
        let path = path.into();
        let mut file = File::open(&path).map_err(|source| ConfigError::Read {
            path: path.clone(),
            source,
        })?;
        let mut yaml = String::new();
        file.read_to_string(&mut yaml)
            .map_err(|source| ConfigError::Read {
                path: path.clone(),
                source,
            })?;
        let mut config =
            serde_norway::from_str::<Self>(&yaml).map_err(|source| ConfigError::Parse {
                path: path.clone(),
                line: source
                    .location()
                    .map(|location| format!(" (line {})", location.line()))
                    .unwrap_or_default(),
                source,
            })?;
        if config.has_capability() {
            require_private(
                &path,
                &file.metadata().map_err(|source| ConfigError::Read {
                    path: path.clone(),
                    source,
                })?,
            )?;
            require_private_parent(&path)?;
        }
        if config
            .current_context
            .as_ref()
            .is_some_and(String::is_empty)
        {
            return Err(ConfigError::EmptyCurrentContext(path));
        }
        config.path = path;
        config.drop_unknown_current();
        Ok(config)
    }

    #[must_use]
    pub fn current_context(&self) -> Option<&str> {
        self.current_context.as_deref()
    }

    fn drop_unknown_current(&mut self) {
        if self
            .current_context
            .as_ref()
            .is_some_and(|name| !self.contexts.contains_key(name))
        {
            self.current_context = None;
        }
    }

    /// Unset current, or set it to an existing context name.
    ///
    /// # Errors
    ///
    /// Returns [`ContextError::ContextNotFound`] when the name is missing from `contexts`.
    pub fn set_current_context(&mut self, name: Option<String>) -> Result<(), ContextError> {
        match none_if_empty(name) {
            Some(name) if !self.contexts.contains_key(&name) => {
                Err(ContextError::ContextNotFound {
                    name: shown_context(&name),
                    path: self.path.clone(),
                })
            }
            name => {
                self.current_context = name;
                Ok(())
            }
        }
    }

    /// Remove a named context.
    ///
    /// # Errors
    ///
    /// Returns [`ContextError::ContextNotFound`] when the name is missing. The map is unchanged.
    pub fn remove_context(&mut self, name: &str) -> Result<RemovedContext, ContextError> {
        if self.contexts.remove(name).is_none() {
            return Err(ContextError::ContextNotFound {
                name: shown_context(name),
                path: self.path.clone(),
            });
        }
        if self.current_context.as_deref() == Some(name) {
            self.current_context = None;
            Ok(RemovedContext::Current)
        } else {
            Ok(RemovedContext::Other)
        }
    }

    #[must_use]
    pub fn context_name<'a>(&'a self, context_override: Option<&'a str>) -> Option<&'a str> {
        context_override
            .or(self.current_context.as_deref())
            .filter(|name| !name.is_empty())
    }

    pub fn load_or_empty(path: impl Into<PathBuf>) -> Result<Self, ConfigError> {
        let path = path.into();
        match Self::load(&path) {
            Ok(config) => Ok(config),
            Err(ConfigError::Read { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
                Ok(Self::new(path, None, BTreeMap::new()))
            }
            Err(error) => Err(error),
        }
    }

    fn has_capability(&self) -> bool {
        self.contexts.values().any(|context| {
            context
                .connections
                .iter()
                .any(|connection| matches!(connection.transport(), Transport::Management(_)))
        })
    }

    fn parent(&self) -> &Path {
        self.path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
    }

    /// Replace the saved file with this copy. A command that loaded the config
    /// earlier and edits part of it uses [`Config::update`] instead.
    pub fn save(&self) -> Result<(), ConfigError> {
        let yaml = serde_norway::to_string(self).map_err(ConfigError::Encode)?;
        let parent = self.parent();
        create_private_directories(parent)?;
        if self.has_capability() {
            require_private_parent(&self.path)?;
        }
        // `replace_file` syncs the directory the path names, and a bare file name names none.
        let target = if self.path.parent().is_some_and(|p| p.as_os_str().is_empty()) {
            Path::new(".").join(&self.path)
        } else {
            self.path.clone()
        };
        replace_file(
            &target,
            yaml.as_bytes(),
            Replace {
                mode: 0o600,
                durability: Durability::FileAndDirectory,
                temp: TempName::Unique,
            },
        )
        .map_err(|error| ConfigError::Write {
            path: self.path.clone(),
            source: error.into(),
        })
    }

    /// Merge a completed enrollment into the latest configuration. The stable
    /// lock is separate from the atomically replaced YAML and covers no RPCs.
    ///
    /// # Errors
    /// Returns lock, load, or save failures, or a context removed during enrollment.
    pub fn save_connection(
        &self,
        context_name: &str,
        connection: Connection,
    ) -> Result<(), ConfigError> {
        self.update(|latest| {
            let context = latest.contexts.get_mut(context_name).ok_or_else(|| {
                ContextError::ContextNotFound {
                    name: shown_context(context_name),
                    path: self.path.clone(),
                }
            })?;
            if !context.connections.contains(&connection) {
                context.connections.push(connection);
            }
            Ok(())
        })
    }

    /// Save a rotated capability in every local context naming its Management Identity.
    ///
    /// # Errors
    /// Returns lock, load or atomic save failures. Call before publishing the secret.
    pub fn save_management_capability(
        &self,
        capability: &ManagementCapability,
    ) -> Result<(), ConfigError> {
        self.update(|latest| {
            let mut replaced = false;
            for context in latest.contexts.values_mut() {
                for connection in &mut context.connections {
                    if let Transport::Management(saved) = &mut connection.transport
                        && saved.machine() == capability.machine()
                    {
                        *saved = capability.clone();
                        replaced = true;
                    }
                }
            }
            if !replaced {
                return Err(ConfigError::ManagementConnectionMissing);
            }
            Ok(())
        })
    }

    /// Apply `update` to the latest saved config under the config lock, so
    /// writes from other commands since this copy was loaded survive.
    ///
    /// # Errors
    /// Returns lock, load or atomic save failures, or the error from `update`.
    pub fn update<E: From<ConfigError>>(
        &self,
        update: impl FnOnce(&mut Self) -> Result<(), E>,
    ) -> Result<(), E> {
        let write_error = |source| ConfigError::Write {
            path: self.path.clone(),
            source,
        };
        create_private_directories(self.parent())?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(self.path.with_added_extension("lock"))
            .map_err(write_error)?;
        rustix::fs::flock(&lock, rustix::fs::FlockOperation::LockExclusive)
            .map_err(|error| write_error(error.into()))?;
        let mut latest = Self::load_or_empty(&self.path)?;
        update(&mut latest)?;
        Ok(latest.save()?)
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn require_private(path: &Path, metadata: &fs::Metadata) -> Result<(), ConfigError> {
    if metadata.permissions().mode() & 0o077 != 0 {
        return Err(ConfigError::PrivatePermissions(path.to_owned()));
    }
    Ok(())
}

fn require_private_parent(path: &Path) -> Result<(), ConfigError> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let metadata = fs::metadata(parent).map_err(|source| ConfigError::Read {
        path: parent.to_owned(),
        source,
    })?;
    require_private(parent, &metadata)
}

fn create_private_directories(path: &Path) -> Result<(), ConfigError> {
    create_private_dir(path, Existing::Keep).map_err(|error| ConfigError::CreateDirectory {
        path: error.path,
        source: error.source,
    })
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Context {
    #[serde(default)]
    pub connections: Vec<Connection>,
}

impl Context {
    pub fn select_connection(&mut self, index: usize) -> bool {
        let Some(prefix) = self.connections.get_mut(..=index) else {
            return false;
        };
        prefix.rotate_right(1);
        true
    }

    /// Drop the connection that names `machine_id`, if any.
    ///
    /// Remaining connections keep their order, so the first remaining entry
    /// stays the default. A Machine this context never named is a no-op.
    pub fn drop_machine(&mut self, machine_id: &MachineId) {
        self.connections
            .retain(|connection| connection.machine_id() != Some(machine_id));
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SelectedConnections {
    pub source: ConnectionSource,
    pub connections: Vec<Connection>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ConnectionSource {
    Direct,
    Context(String),
    LocalSocket,
    /// This device's Server Access, from Cloud.
    Cloud,
}

impl ConnectionSource {
    /// Whether a connection from this source over `transport` is the person's own Full
    /// access: SSH or the local socket on a connection Cloud didn't hand over. Cloud's
    /// Server Access can name an SSH endpoint of its own, so nothing from it is.
    #[must_use]
    pub fn own_full_access(&self, transport: &Transport) -> bool {
        !matches!(self, Self::Cloud) && transport.says_who_answers()
    }
}

impl fmt::Display for ConnectionSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Direct => f.write_str("the given connection"),
            Self::Context(name) => write!(f, "context {}", name.escape_debug()),
            Self::LocalSocket => f.write_str("the local socket"),
            Self::Cloud => f.write_str("Cloud"),
        }
    }
}

pub fn select_connections(
    direct: Option<Connection>,
    config: Option<&Config>,
    context_override: Option<&str>,
    local_socket_available: bool,
    local_socket: impl AsRef<Path>,
) -> Result<SelectedConnections, ContextError> {
    if let Some(connection) = direct {
        return Ok(SelectedConnections {
            source: ConnectionSource::Direct,
            connections: vec![connection],
        });
    }
    if let Some(config) = config {
        if config.contexts.is_empty() {
            return Err(ContextError::NoContexts(config.path.clone()));
        }
        let name = config
            .context_name(context_override)
            .ok_or_else(|| ContextError::NoCurrentContext(config.path.clone()))?;
        let context = config
            .contexts
            .get(name)
            .ok_or_else(|| ContextError::ContextNotFound {
                name: shown_context(name),
                path: config.path.clone(),
            })?;
        if context.connections.is_empty() {
            return Err(ContextError::NoConnections {
                name: shown_context(name),
            });
        }
        return Ok(SelectedConnections {
            source: ConnectionSource::Context(name.to_owned()),
            connections: context.connections.clone(),
        });
    }
    if local_socket_available {
        return Ok(SelectedConnections {
            source: ConnectionSource::LocalSocket,
            connections: vec![
                Connection::unix(local_socket.as_ref()).map_err(ContextError::Connection)?,
            ],
        });
    }
    Err(ContextError::NoConfig)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Connection {
    transport: Transport,
    machine_id: Option<MachineId>,
    /// The Server's name, where Cloud knows it. Display only.
    name: Option<String>,
    address_hints: Vec<IpAddr>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Transport {
    Management(ManagementCapability),
    Ssh {
        destination: SshDestination,
        key_file: Option<PathBuf>,
    },
    Tcp(SocketAddr),
    Unix(PathBuf),
}

impl Transport {
    /// SSH or the local socket: the transports that reach a Server's daemon as the person
    /// themself, which Cloud doesn't carry. Plain TCP authenticates no one, and a
    /// Management connection may be an Operator slot.
    #[must_use]
    pub fn says_who_answers(&self) -> bool {
        matches!(self, Self::Ssh { .. } | Self::Unix(_))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ConnectionFile {
    #[serde(flatten)]
    transport: TransportFile,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ssh_key_file: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    machine_id: Option<MachineId>,
    /// Read from Cloud's runner connections, never written: a config file with it would
    /// stop older CLIs, which refuse unknown fields.
    #[serde(default, skip_serializing)]
    name: Option<String>,
    #[serde(default, skip_serializing)]
    addresses: Vec<IpAddr>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum TransportFile {
    Management(ManagementCapability),
    Ssh(String),
    Tcp(SocketAddr),
    Unix(PathBuf),
}

impl Connection {
    /// As a message names it: an SSH destination as `ssh://USER@HOST`, without its user,
    /// which may be a session token; a Management connection by its Machine ID; a TCP
    /// address whole; a Unix socket by its path when that path exists here.
    #[must_use]
    pub fn shown(&self) -> Shown {
        match &self.transport {
            Transport::Ssh { destination, .. } => redacted(&match destination.port() {
                Some(port) => format!("ssh://{}:{port}", destination.copy_target()),
                None => format!("ssh://{}", destination.copy_target()),
            }),
            Transport::Management(_) => match &self.machine_id {
                Some(machine_id) => {
                    Shown::joined(Shown::word("management"), ":", Shown::of(machine_id))
                }
                None => Shown::placeholder("CAPABILITY"),
            },
            Transport::Tcp(address) => Shown::joined(Shown::word("tcp"), "://", Shown::of(address)),
            Transport::Unix(path) => Shown::joined(
                Shown::word("unix"),
                "://",
                ExistingPath::parse(&path.to_string_lossy())
                    .map_or_else(|| Shown::placeholder("PATH"), |path| Shown::of(&path)),
            ),
        }
    }

    /// A Management Capability connection. The error never echoes the value.
    ///
    /// # Errors
    /// Returns [`ConnectionError::ManagementCapability`] when the value is malformed.
    pub fn management(capability: impl AsRef<str>) -> Result<Self, ConnectionError> {
        Ok(Self {
            transport: Transport::Management(
                ManagementCapability::parse(capability)
                    .map_err(|_| ConnectionError::ManagementCapability)?,
            ),
            machine_id: None,
            name: None,
            address_hints: Vec::new(),
        })
    }

    /// A Management connection to the Machine whose identity is `machine`, proving the
    /// Device whose key is `device`.
    #[must_use]
    pub fn device_to(machine: ManagementIdentity, device: [u8; 32]) -> Self {
        Self {
            transport: Transport::Management(ManagementCapability::new(machine, device)),
            machine_id: None,
            name: None,
            address_hints: Vec::new(),
        }
    }

    #[must_use]
    pub fn ssh(destination: SshDestination) -> Self {
        Self {
            transport: Transport::Ssh {
                destination,
                key_file: None,
            },
            machine_id: None,
            name: None,
            address_hints: Vec::new(),
        }
    }

    #[must_use]
    pub fn tcp(address: SocketAddr) -> Self {
        Self {
            transport: Transport::Tcp(address),
            machine_id: None,
            name: None,
            address_hints: Vec::new(),
        }
    }

    pub fn unix(path: impl Into<PathBuf>) -> Result<Self, ConnectionError> {
        let path = path.into();
        if !path.is_absolute() {
            return Err(ConnectionError::UnixPath);
        }
        Ok(Self {
            transport: Transport::Unix(path),
            machine_id: None,
            name: None,
            address_hints: Vec::new(),
        })
    }

    #[must_use]
    pub fn with_machine_id(mut self, machine_id: MachineId) -> Self {
        self.machine_id = Some(machine_id);
        self
    }

    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    #[must_use]
    pub fn with_address_hints(mut self, address_hints: Vec<IpAddr>) -> Self {
        self.address_hints = address_hints;
        self
    }

    #[must_use]
    pub fn with_device(mut self, secret: [u8; 32]) -> Self {
        if let Transport::Management(capability) = &self.transport {
            self.transport =
                Transport::Management(ManagementCapability::new(*capability.machine(), secret));
        }
        self
    }

    pub fn with_ssh_key_file(mut self, path: impl Into<PathBuf>) -> Result<Self, ConnectionError> {
        let Transport::Ssh { key_file, .. } = &mut self.transport else {
            return Err(ConnectionError::SshKeyTransport);
        };
        *key_file = Some(path.into());
        Ok(self)
    }

    #[must_use]
    pub fn transport(&self) -> &Transport {
        &self.transport
    }

    #[must_use]
    pub fn ssh_key_file(&self) -> Option<&Path> {
        match &self.transport {
            Transport::Ssh { key_file, .. } => key_file.as_deref(),
            Transport::Management(_) | Transport::Tcp(_) | Transport::Unix(_) => None,
        }
    }

    #[must_use]
    pub fn machine_id(&self) -> Option<&MachineId> {
        self.machine_id.as_ref()
    }

    #[must_use]
    pub fn address_hints(&self) -> &[IpAddr] {
        &self.address_hints
    }

    /// The Server this connection enters, as people read it: its name, else its Machine ID.
    #[must_use]
    pub fn server(&self) -> Option<String> {
        self.name
            .clone()
            .or_else(|| self.machine_id.map(|id| id.to_string()))
    }

    /// Whether `other` is this connection, allowing for a rotated Management Capability.
    #[must_use]
    pub fn is_same(&self, other: &Self) -> bool {
        self.machine_id == other.machine_id
            && match (&self.transport, &other.transport) {
                (Transport::Management(left), Transport::Management(right)) => {
                    left.machine() == right.machine()
                }
                (left, right) => left == right,
            }
    }
}

impl fmt::Display for Connection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.transport {
            Transport::Management(_) => match self.machine_id {
                Some(machine_id) => write!(formatter, "management:{machine_id}"),
                None => formatter.write_str("management:[redacted]"),
            },
            Transport::Ssh { destination, .. } => write!(formatter, "ssh://{destination}"),
            Transport::Tcp(address) => write!(formatter, "tcp://{address}"),
            Transport::Unix(path) => write!(formatter, "unix://{}", path.display()),
        }
    }
}

/// A context's name as a message names it: whole when it is one lowercase DNS label, the
/// shape `ployz link` names contexts by, else `<CONTEXT>`. Names aren't checked when a
/// context is saved, and a name typed for one that doesn't exist may be anything.
#[must_use]
pub fn shown_context(name: &str) -> Shown {
    Label::parse(name).map_or_else(|| Shown::placeholder("CONTEXT"), |label| Shown::of(&label))
}

/// A connection as typed, as `--connect` shows it again: whole when it parses and every
/// part of it shows, a TCP address or an existing Unix socket. None for an SSH destination,
/// whose user may be a session token, so the retry names `CONNECT` instead of reaching
/// another user.
#[must_use]
pub fn shown(typed: &str) -> Option<Shown> {
    match typed.parse::<Connection>().ok()?.transport {
        Transport::Tcp(address) => Some(Shown::joined(
            Shown::word("tcp"),
            "://",
            Shown::of(&address),
        )),
        Transport::Unix(path) => ExistingPath::parse(&path.to_string_lossy())
            .map(|path| Shown::joined(Shown::word("unix"), "://", Shown::of(&path))),
        Transport::Ssh { .. } | Transport::Management(_) => None,
    }
}

/// A connection as typed, as an error names it: what parses of it as a URL, with its user
/// info, path, query, fragment and any scheme Ployz doesn't know marked in their place. A
/// Management Capability, or text that is no URL, as a placeholder.
#[must_use]
pub fn redacted(typed: &str) -> Shown {
    if typed.starts_with("management:") || is_management_capability(typed) {
        return Shown::placeholder("CAPABILITY");
    }
    let url = match typed.contains("://") {
        true => url::Url::parse(typed),
        false => url::Url::parse(&format!("ssh://{typed}")),
    };
    url.map_or_else(
        |_| Shown::placeholder("CONNECTION"),
        |url| Shown::url_redacted(&url, &["ssh", "tcp", "ssh+go", "ssh+cli"]),
    )
}

// Management Capabilities are `ployz1:`-prefixed secrets, not SSH destinations.
// Recognize even malformed pastes here so parse errors never echo their secret.
#[must_use]
pub fn is_management_capability(value: &str) -> bool {
    value.trim().starts_with("ployz1:")
}

impl FromStr for Connection {
    type Err = ConnectionError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.starts_with("management:") || is_management_capability(value) {
            return Err(ConnectionError::ManagementConfigOnly);
        }
        if let Some(address) = value.strip_prefix("tcp://") {
            return address
                .parse()
                .map(Self::tcp)
                .map_err(|_| ConnectionError::TcpAddress(redacted(value)));
        }
        if let Some(path) = value.strip_prefix("unix://") {
            return Self::unix(path);
        }
        if value.starts_with("ssh+go://") || value.starts_with("ssh+cli://") {
            return Err(ConnectionError::RemovedScheme(redacted(value)));
        }
        if value.contains("://") && !value.starts_with("ssh://") {
            return Err(ConnectionError::UnsupportedScheme(redacted(value)));
        }
        SshDestination::parse(value.strip_prefix("ssh://").unwrap_or(value)).map(Self::ssh)
    }
}

impl Serialize for Connection {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let transport = match &self.transport {
            Transport::Management(capability) => TransportFile::Management(capability.clone()),
            Transport::Ssh { destination, .. } => TransportFile::Ssh(destination.to_string()),
            Transport::Tcp(address) => TransportFile::Tcp(*address),
            Transport::Unix(path) => TransportFile::Unix(path.clone()),
        };
        ConnectionFile {
            transport,
            ssh_key_file: self.ssh_key_file().map(Path::to_owned),
            machine_id: self.machine_id,
            name: None,
            addresses: Vec::new(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Connection {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let file = ConnectionFile::deserialize(deserializer)?;
        let transport = match (file.transport, file.ssh_key_file) {
            (TransportFile::Ssh(destination), key_file) => Transport::Ssh {
                destination: SshDestination::parse(destination).map_err(de::Error::custom)?,
                key_file,
            },
            (TransportFile::Management(capability), None) => Transport::Management(capability),
            (TransportFile::Tcp(address), None) => Transport::Tcp(address),
            (TransportFile::Unix(path), None) if path.is_absolute() => Transport::Unix(path),
            (TransportFile::Unix(_), None) => {
                return Err(de::Error::custom(ConnectionError::UnixPath));
            }
            (
                TransportFile::Management(_) | TransportFile::Tcp(_) | TransportFile::Unix(_),
                Some(_),
            ) => {
                return Err(de::Error::custom(ConnectionError::SshKeyTransport));
            }
        };
        Ok(Self {
            transport,
            machine_id: file.machine_id,
            name: file.name,
            address_hints: file.addresses,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SshDestination {
    value: String,
    target: String,
    copy_target: String,
    port: Option<u16>,
}

impl SshDestination {
    pub fn parse(value: impl Into<String>) -> Result<Self, ConnectionError> {
        let value = value.into();
        if is_management_capability(&value) {
            return Err(ConnectionError::ManagementConfigOnly);
        }
        let Some((user, destination)) = value.split_once('@') else {
            return Err(ConnectionError::SshDestination(redacted(&value)));
        };
        if !valid_ssh_user(user)
            || destination.is_empty()
            || destination.contains('@')
            || value.chars().any(char::is_whitespace)
        {
            return Err(ConnectionError::SshDestination(redacted(&value)));
        }
        let (host, port) = split_ssh_port(destination)
            .ok_or_else(|| ConnectionError::SshDestination(redacted(&value)))?;
        if !valid_ssh_host(host) {
            return Err(ConnectionError::SshDestination(redacted(&value)));
        }
        let target = format!("{user}@{host}");
        let copy_target = if host.contains(':') {
            format!("{user}@[{host}]")
        } else {
            target.clone()
        };
        Ok(Self {
            value,
            target,
            copy_target,
            port,
        })
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.value
    }

    #[must_use]
    pub fn target(&self) -> &str {
        &self.target
    }

    #[must_use]
    pub fn user(&self) -> &str {
        self.target
            .split_once('@')
            .map_or(self.target.as_str(), |(user, _)| user)
    }

    /// The host, without the user.
    #[must_use]
    pub fn host(&self) -> &str {
        self.target
            .split_once('@')
            .map_or(self.target.as_str(), |(_, host)| host)
    }

    /// Return the SCP target, with IPv6 hosts bracketed to distinguish its path separator.
    #[must_use]
    pub fn copy_target(&self) -> &str {
        &self.copy_target
    }

    #[must_use]
    pub fn port(&self) -> Option<u16> {
        self.port
    }
}

fn valid_ssh_user(user: &str) -> bool {
    !user.is_empty()
        && !user.starts_with('-')
        && user
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "._-".contains(character))
}

fn valid_ssh_host(host: &str) -> bool {
    if host.contains(':') {
        return host.parse::<Ipv6Addr>().is_ok();
    }
    !host.is_empty()
        && !host.starts_with('-')
        && host
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || ".-_".contains(character))
}

/// The host and port of `destination`. A bracketed IPv6 host comes back bare, since ssh
/// resolves `[2001:db8::1]` as a hostname (#3437).
fn split_ssh_port(destination: &str) -> Option<(&str, Option<u16>)> {
    if let Some(bracketed) = destination.strip_prefix('[') {
        let (host, suffix) = bracketed.split_once(']')?;
        if host.parse::<Ipv6Addr>().is_err() {
            return None;
        }
        return match suffix {
            "" => Some((host, None)),
            value if value.starts_with(':') => value[1..]
                .parse::<u16>()
                .ok()
                .filter(|port| *port != 0)
                .map(|port| (host, Some(port))),
            _ => None,
        };
    }
    if destination.matches(':').count() == 1 {
        let (host, port) = destination.rsplit_once(':')?;
        return (!host.is_empty())
            .then(|| port.parse::<u16>().ok().filter(|port| *port != 0))
            .flatten()
            .map(|port| (host, Some(port)));
    }
    if destination.contains(':') && destination.parse::<Ipv6Addr>().is_err() {
        return None;
    }
    Some((destination, None))
}

impl fmt::Display for SshDestination {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.value)
    }
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error(
        "the Management connection was removed from the config before its replacement could be saved"
    )]
    ManagementConnectionMissing,
    #[error(transparent)]
    Context(#[from] ContextError),
    #[error("Could not read Ployz config {path}.")]
    Read { path: PathBuf, source: io::Error },
    #[error("Could not parse Ployz config {path}{line}.")]
    Parse {
        path: PathBuf,
        /// ` (line N)` where the parser stopped, or empty.
        line: String,
        source: serde_norway::Error,
    },
    #[error("credential storage {0} must not grant group or other permissions")]
    PrivatePermissions(PathBuf),
    #[error("current context cannot be empty in Ployz config {0}")]
    EmptyCurrentContext(PathBuf),
    #[error("Could not encode Ployz config.")]
    Encode(#[source] serde_norway::Error),
    #[error("Could not create Ployz config directory {path}.")]
    CreateDirectory { path: PathBuf, source: io::Error },
    #[error("Could not write Ployz config {path}.")]
    Write { path: PathBuf, source: io::Error },
}

impl Coded for ConfigError {
    fn code(&self) -> RpcErrorCode {
        match self {
            ConfigError::Context(error) => error.code(),
            ConfigError::Parse { .. }
            | ConfigError::PrivatePermissions(_)
            | ConfigError::EmptyCurrentContext(_)
            | ConfigError::Read { .. }
            | ConfigError::Write { .. }
            | ConfigError::CreateDirectory { .. }
            | ConfigError::Encode(_)
            | ConfigError::ManagementConnectionMissing => RpcErrorCode::Internal,
        }
    }
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum ConnectionError {
    #[error("invalid Management Capability")]
    ManagementCapability,
    #[error(
        "store Management Capabilities in a private context config; do not pass them as command arguments"
    )]
    ManagementConfigOnly,
    #[error("invalid SSH destination {0:?}")]
    SshDestination(Shown),
    #[error("invalid TCP address {0:?}")]
    TcpAddress(Shown),
    #[error("Unix connection path must be absolute")]
    UnixPath,
    #[error("connection scheme was removed: {0:?}")]
    RemovedScheme(Shown),
    #[error("ssh_key_file requires the SSH transport")]
    SshKeyTransport,
    #[error("unsupported connection scheme: {0:?}")]
    UnsupportedScheme(Shown),
}

impl Coded for ConnectionError {
    fn code(&self) -> RpcErrorCode {
        RpcErrorCode::InvalidArgument
    }
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum ContextError {
    #[error("no Ployz config or local daemon socket is available")]
    NoConfig,
    #[error("no contexts found in Ployz config {0}")]
    NoContexts(PathBuf),
    #[error("current context is not set in Ployz config {0}")]
    NoCurrentContext(PathBuf),
    #[error("context {name} not found in Ployz config {path}")]
    ContextNotFound { name: Shown, path: PathBuf },
    #[error("Context {name} has no Servers.")]
    NoConnections { name: Shown },
    #[error(transparent)]
    Connection(ConnectionError),
}

impl Coded for ContextError {
    fn code(&self) -> RpcErrorCode {
        match self {
            ContextError::NoConfig
            | ContextError::NoContexts(_)
            | ContextError::ContextNotFound { .. }
            | ContextError::NoConnections { .. } => RpcErrorCode::NotFound,
            ContextError::NoCurrentContext(_) | ContextError::Connection(_) => {
                RpcErrorCode::InvalidArgument
            }
        }
    }
}

#[cfg(test)]
mod tests;

impl crate::shown::Public for SshDestination {}
