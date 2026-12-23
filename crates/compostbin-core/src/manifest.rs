use crate::error::{At, InvalidPercent, InvalidSize, InvalidSocketMode, ManifestError};
use crate::workspace::exclude::ExcludePattern;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize, Serializer};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use toml::{Table, Value};

const DEFAULT_CONTAINER_CPUS: u32 = 4;
const DEFAULT_CONTAINER_DISK: Size = Size::gibibytes(8);
const DEFAULT_CONTAINER_MEMORY: Size = Size::gibibytes(8);
const DEFAULT_WATCHDOG_HOST_OPEN_FILES_PERCENT: Percent = Percent(75);
const DEFAULT_HOST_CONCURRENCY: usize = 8;
const DEFAULT_IMAGE: &str = "compostbin/base:latest";
pub const MANIFEST_RELATIVE_PATH: &str = ".config/compostbin.toml";
pub const PROFILES_DIR: &str = "~/.config/compostbin/profiles";
pub const USER_CONFIG_PATH: &str = "~/.config/compostbin/config.toml";
/// Set by compostbin in exec'd processes, so `[container]` may not name them.
pub const RESERVED_VARIABLES: [&str; 3] = ["CLAUDE_CONFIG_DIR", "IS_SANDBOX", "WAYLAND_DISPLAY"];

/// Renders only what differs from the defaults, except `[project] image`.
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Manifest {
  #[serde(skip_serializing_if = "ClaudeConfig::is_default")]
  pub claude: ClaudeConfig,
  #[serde(skip_serializing_if = "ContainerConfig::is_default")]
  pub container: ContainerConfig,
  #[serde(skip_serializing_if = "HostConfig::is_empty")]
  pub host: HostConfig,
  #[serde(skip_serializing_if = "ImageConfig::is_empty")]
  pub image: ImageConfig,
  #[serde(
    serialize_with = "PathEntry::serialize_sorted_by_source",
    skip_serializing_if = "Vec::is_empty"
  )]
  pub paths: Vec<PathEntry>,
  pub project: ProjectConfig,
  #[serde(skip_serializing_if = "WatchdogConfig::is_default")]
  pub watchdog: WatchdogConfig,
  #[serde(skip_serializing_if = "WorkspaceConfig::is_default")]
  pub workspace: WorkspaceConfig,
}

impl Manifest {
  pub fn named_after(project_dir: &Path) -> Self {
    Self {
      project: ProjectConfig {
        name: project_dir
          .file_name()
          .map(|basename| basename.to_string_lossy().into_owned()),
        ..ProjectConfig::default()
      },
      ..Self::default()
    }
  }

  /// Includes the local manifest beside it, if any. Each key it sets replaces the shared one,
  /// tables merging key by key down to a whole host command, and its `[container] env`,
  /// `[workspace] exclude` and `[[paths]]` are added. Either file may be absent.
  pub fn load(path: &Path) -> Result<Self, ManifestError> {
    Self::load_with(path, &UserConfig::default())
  }

  /// As `load`, over the defaults `user` sets and with what it adds to every manifest.
  pub fn load_with(path: &Path, user: &UserConfig) -> Result<Self, ManifestError> {
    let mut manifest = Self::load_over(path, user.defaults())?;
    user.extend(&mut manifest, path)?;
    Ok(manifest)
  }

  fn load_over(path: &Path, mut shared: Table) -> Result<Self, ManifestError> {
    overlay(&mut shared, Table::load_if_present(path)?.unwrap_or_default(), &[]);
    let local_path = local_path(path);

    let Some(mut local) = Table::load_if_present(&local_path)? else {
      return from_table(path, shared);
    };

    // Parsed alone too, so a mistake in it names its own file.
    let local_paths = from_table::<Self>(&local_path, with_shared_sockets(&local, &shared))?.paths;
    local.remove(PATHS_KEY);
    overlay(&mut shared, local, &[]);

    let mut manifest: Self = from_table(path, shared)?;
    manifest.paths.extend(
      local_paths
        .into_iter()
        .map(|entry| PathEntry { local: true, ..entry }),
    );

    Ok(manifest)
  }

  /// `path` alone, without a local manifest, over the defaults `user` sets and with what it adds.
  pub fn parse(path: &Path, user: &UserConfig) -> Result<Self, ManifestError> {
    let mut table = user.defaults();
    overlay(&mut table, read_table(path)?, &[]);
    let mut manifest = from_table(path, table)?;
    user.extend(&mut manifest, path)?;
    Ok(manifest)
  }
}

const PATHS_KEY: &str = "paths";

/// A partial host command could not stand alone, so a local one replaces the shared one whole.
const WHOLE_ENTRIES: &[&str] = &["host", "commands"];

/// `local`, each socket in it given the shared socket's `source` if it sets none. Only `source` is required, and
/// taking no other key keeps a mistake in the shared socket out of an error naming `local`.
fn with_shared_sockets(local: &Table, shared: &Table) -> Table {
  let sockets = |table: &Table| {
    table
      .get("host")
      .and_then(|host| host.get("sockets"))
      .and_then(Value::as_table)
      .cloned()
  };
  let mut local = local.clone();

  if let (Some(base), Some(mut over)) = (sockets(shared), sockets(&local)) {
    for (name, socket) in &mut over {
      let source = base.get(name).and_then(|shared| shared.get(SOURCE_KEY));
      if let (Value::Table(socket), Some(source)) = (socket, source) {
        socket.entry(SOURCE_KEY).or_insert_with(|| source.clone());
      }
    }
    local["host"]["sockets"] = Value::Table(over);
  }

  local
}

const SOURCE_KEY: &str = "source";

const CONTAINER: &[&str] = &["container"];
/// Gathers every file's names, where other lists take the last file's.
const ENV: &[&str] = &["container", "env"];
/// Concatenated without removing duplicates, because the last matching pattern takes precedence.
const EXCLUDE: &[&str] = &["workspace", "exclude"];

fn overlay(shared: &mut Table, local: Table, at: &[&str]) {
  // A variable `local` passes through no longer takes the value `shared` gave it.
  if at == CONTAINER
    && let (Some(Value::Array(env)), Some(Value::Table(environment))) =
      (local.get("env"), shared.get_mut("environment"))
  {
    for name in env.iter().filter_map(Value::as_str) {
      environment.remove(name);
    }
  }

  for (key, value) in local {
    let nested: Vec<&str> = at.iter().copied().chain([key.as_str()]).collect();

    match (shared.get_mut(&key), value) {
      (Some(Value::Table(base)), Value::Table(over)) if at != WHOLE_ENTRIES => overlay(base, over, &nested),
      (Some(Value::Array(base)), Value::Array(over)) if nested == ENV => {
        for name in over {
          if !base.contains(&name) {
            base.push(name);
          }
        }
      }
      (Some(Value::Array(base)), Value::Array(over)) if nested == EXCLUDE => base.extend(over),
      (_, value) => {
        shared.insert(key.clone(), value);
      }
    }
  }
}

/// Edits only the file `entry` belongs in, keeping every other key that file sets.
pub fn record_path(manifest_path: &Path, entry: &PathEntry) -> Result<(), ManifestError> {
  let path = if entry.local {
    local_path(manifest_path)
  } else {
    manifest_path.to_path_buf()
  };

  let mut table = Table::load_if_present(&path)?.unwrap_or_default();
  let mut paths: Vec<PathEntry> = match table.remove(PATHS_KEY) {
    Some(recorded) => recorded.try_into().map_err(|source| ManifestError::Parse {
      path: path.clone(),
      source,
    })?,
    None => Vec::new(),
  };

  paths.push(entry.clone());
  paths.sort_by(|left, right| left.source.cmp(&right.source));

  let rendered = Value::try_from(paths).map_err(|source| ManifestError::Render {
    path: path.clone(),
    source,
  })?;
  table.insert(PATHS_KEY.to_string(), rendered);

  table.save(&path)
}

pub fn profile_path(name: &str) -> String {
  format!("{PROFILES_DIR}/{name}.toml")
}

pub trait TomlFile: Serialize + DeserializeOwned {
  fn load_if_present(path: &Path) -> Result<Option<Self>, ManifestError> {
    let text = match std::fs::read_to_string(path).at(path) {
      Ok(text) => text,
      Err(error) if error.is_not_found() => return Ok(None),
      Err(error) => return Err(error.into()),
    };

    parse_toml(path, &text).map(Some)
  }

  fn save(&self, path: &Path) -> Result<(), ManifestError> {
    let rendered = toml::to_string(self).map_err(|source| ManifestError::Render {
      path: path.to_path_buf(),
      source,
    })?;

    if let Some(parent) = path.parent() {
      std::fs::create_dir_all(parent).at(parent)?;
    }

    Ok(std::fs::write(path, rendered).at(path)?)
  }
}

fn parse_toml<T: DeserializeOwned>(path: &Path, text: &str) -> Result<T, ManifestError> {
  toml::from_str(text).map_err(|source| ManifestError::Parse {
    path: path.to_path_buf(),
    source,
  })
}

fn read_table(path: &Path) -> Result<Table, ManifestError> {
  parse_toml(path, &std::fs::read_to_string(path).at(path)?)
}

fn from_table<T: DeserializeOwned>(path: &Path, table: Table) -> Result<T, ManifestError> {
  table.try_into().map_err(|source| ManifestError::Parse {
    path: path.to_path_buf(),
    source,
  })
}

impl TomlFile for Manifest {}
impl TomlFile for Table {}
impl TomlFile for UserConfig {}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct UserConfig {
  pub claude: UserClaudeConfig,
  pub container: UserContainerConfig,
  pub host: UserHostConfig,
  pub watchdog: UserWatchdogConfig,
  pub workspace: UserWorkspaceConfig,
}

impl UserConfig {
  /// This config's manifest defaults, as a table for the manifest to overlay.
  fn defaults(&self) -> Table {
    let mut defaults = Table::new();
    let mut set = |name: &str, key: &str, value: Value| {
      if let Value::Table(table) = defaults
        .entry(name)
        .or_insert_with(|| Value::Table(Table::new()))
      {
        table.insert(key.to_string(), value);
      }
    };

    if !self.container.env.is_empty() {
      let env = self
        .container
        .env
        .iter()
        .cloned()
        .map(Value::String)
        .collect();
      set("container", "env", Value::Array(env));
    }
    if !self.container.environment.is_empty() {
      let environment = self
        .container
        .environment
        .iter()
        .map(|(name, value)| (name.clone(), Value::String(value.clone())))
        .collect();
      set("container", "environment", Value::Table(environment));
    }
    if let Some(concurrency) = self.host.concurrency {
      let concurrency = i64::try_from(concurrency).expect("read from TOML, so it fits an i64");
      set("host", "concurrency", Value::Integer(concurrency));
    }
    if let Some(percent) = self.watchdog.host_open_files_percent {
      set("watchdog", "host_open_files_percent", Value::Integer(percent.into()));
    }
    if !self.workspace.exclude.is_empty() {
      let exclude = self
        .workspace
        .exclude
        .iter()
        .cloned()
        .map(|pattern| Value::String(pattern.into()))
        .collect();
      set("workspace", "exclude", Value::Array(exclude));
    }

    defaults
  }

  /// What this config adds to every manifest, whatever the manifest at `path` sets. A socket the
  /// manifest declares differently under the same name, or at the same target, is refused.
  fn extend(&self, manifest: &mut Manifest, path: &Path) -> Result<(), ManifestError> {
    manifest.host.clipboard |= self.host.clipboard;

    for &port in &self.host.ports {
      if !manifest.host.ports.contains(&port) {
        manifest.host.ports.push(port);
      }
    }

    for (name, socket) in &self.host.sockets {
      if manifest.host.sockets.get(name) == Some(socket) {
        continue;
      }

      let target = socket.target(name);
      if let Some(theirs) = manifest
        .host
        .sockets
        .iter()
        .find_map(|(theirs, other)| (theirs == name || other.target(theirs) == target).then_some(theirs))
      {
        return Err(ManifestError::SocketConflict {
          path: path.to_path_buf(),
          socket: theirs.clone(),
          global: name.clone(),
        });
      }

      manifest.host.sockets.insert(name.clone(), socket.clone());
    }

    Ok(())
  }
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct UserClaudeConfig {
  pub keychain: bool,
  pub shared: Vec<String>,
}

/// Under the manifests' own: they add to `env`, and set `environment` variable by variable.
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct UserContainerConfig {
  #[serde(deserialize_with = "ContainerConfig::deserialize_env")]
  pub env: Vec<String>,
  #[serde(deserialize_with = "ContainerConfig::deserialize_environment")]
  pub environment: BTreeMap<String, String>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct UserHostConfig {
  pub clipboard: bool,
  /// A default; the manifest's wins.
  pub concurrency: Option<usize>,
  /// Forwarded in every session, beside the manifest's.
  pub ports: Vec<u16>,
  /// Relayed in every session, beside the manifest's.
  #[serde(deserialize_with = "HostConfig::deserialize_sockets")]
  pub sockets: BTreeMap<String, HostSocket>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct UserWatchdogConfig {
  /// A default; the manifest's wins.
  pub host_open_files_percent: Option<Percent>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct UserWorkspaceConfig {
  /// Prepended to the manifest's, which can negate them.
  pub exclude: Vec<ExcludePattern>,
}

pub(crate) fn local_path(manifest_path: &Path) -> PathBuf {
  manifest_path.with_extension("local.toml")
}

#[derive(Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ClaudeConfig {
  /// Overrides the per-session default under `SESSIONS_DIR`.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub home: Option<String>,
  /// `~/.claude` entries beyond the host settings every session already gets.
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub shared: Vec<String>,
}

impl ClaudeConfig {
  fn is_default(&self) -> bool {
    *self == Self::default()
  }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ContainerConfig {
  #[serde(skip_serializing_if = "ContainerConfig::is_default_cpus")]
  pub cpus: u32,
  /// The capacity of the rootfs and, separately, of the disk for excluded paths. Both are sparse.
  #[serde(skip_serializing_if = "ContainerConfig::is_default_disk")]
  pub disk: Size,
  #[serde(
    deserialize_with = "ContainerConfig::deserialize_env",
    skip_serializing_if = "Vec::is_empty"
  )]
  pub env: Vec<String>,
  /// Variables set to these values, where `env` passes the host's through.
  #[serde(
    deserialize_with = "ContainerConfig::deserialize_environment",
    skip_serializing_if = "BTreeMap::is_empty"
  )]
  pub environment: BTreeMap<String, String>,
  #[serde(skip_serializing_if = "ContainerConfig::is_default_memory")]
  pub memory: Size,
  /// Run as `claude` in the project directory when the container is created.
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub setup: Vec<String>,
}

impl Default for ContainerConfig {
  fn default() -> Self {
    Self {
      cpus: DEFAULT_CONTAINER_CPUS,
      disk: DEFAULT_CONTAINER_DISK,
      env: Vec::new(),
      environment: BTreeMap::new(),
      memory: DEFAULT_CONTAINER_MEMORY,
      setup: Vec::new(),
    }
  }
}

impl ContainerConfig {
  fn is_default(&self) -> bool {
    *self == Self::default()
  }

  fn is_default_cpus(cpus: &u32) -> bool {
    *cpus == DEFAULT_CONTAINER_CPUS
  }

  fn is_default_disk(disk: &Size) -> bool {
    *disk == DEFAULT_CONTAINER_DISK
  }

  fn is_default_memory(memory: &Size) -> bool {
    *memory == DEFAULT_CONTAINER_MEMORY
  }

  fn deserialize_env<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    let env = Vec::<String>::deserialize(deserializer)?;

    if let Some(name) = env.iter().find(|name| is_reserved(name)) {
      return Err(reserved_error(name));
    }

    Ok(env)
  }

  /// A bad name or value would otherwise fail out of sight, as the container starts.
  fn deserialize_environment<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
  ) -> Result<BTreeMap<String, String>, D::Error> {
    let environment = BTreeMap::<String, String>::deserialize(deserializer)?;

    for (name, value) in &environment {
      if !is_variable_name(name) {
        return Err(serde::de::Error::custom(format!(
          "environment variable `{name}` must be letters, digits and `_`, not starting with a digit"
        )));
      }
      if is_reserved(name) {
        return Err(reserved_error(name));
      }
      if value.contains('\0') {
        return Err(serde::de::Error::custom(format!(
          "environment variable `{name}`'s value has a NUL, which no process can be given"
        )));
      }
    }

    Ok(environment)
  }
}

fn is_reserved(name: &str) -> bool {
  RESERVED_VARIABLES.contains(&name)
}

fn reserved_error<E: serde::de::Error>(name: &str) -> E {
  E::custom(format!("environment variable `{name}` is set by compostbin"))
}

fn is_variable_name(name: &str) -> bool {
  name
    .chars()
    .next()
    .is_some_and(|first| !first.is_ascii_digit())
    && name
      .chars()
      .all(|character| character.is_ascii_alphanumeric() || character == '_')
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct Size(u64);

/// `Display` relies on largest-first order.
const SIZE_UNITS: [(char, u64); 3] = [('G', 1 << 30), ('M', 1 << 20), ('K', 1 << 10)];

impl Size {
  pub const fn gibibytes(count: u64) -> Self {
    Self(count << 30)
  }

  pub fn bytes(self) -> u64 {
    self.0
  }
}

impl std::str::FromStr for Size {
  type Err = InvalidSize;

  fn from_str(text: &str) -> Result<Self, InvalidSize> {
    let invalid = || InvalidSize(text.to_string());
    let trimmed = text.trim();

    let (digits, scale) = match trimmed.char_indices().last() {
      Some((at, unit)) if unit.is_ascii_alphabetic() => {
        let (_, scale) = SIZE_UNITS
          .iter()
          .find(|(name, _)| name.eq_ignore_ascii_case(&unit))
          .ok_or_else(invalid)?;

        (&trimmed[..at], *scale)
      }
      _ => (trimmed, 1),
    };

    digits
      .trim()
      .parse::<u64>()
      .ok()
      .and_then(|count| count.checked_mul(scale))
      .filter(|&bytes| bytes > 0)
      .map(Self)
      .ok_or_else(invalid)
  }
}

impl TryFrom<String> for Size {
  type Error = InvalidSize;

  fn try_from(text: String) -> Result<Self, InvalidSize> {
    text.parse()
  }
}

impl From<Size> for String {
  fn from(size: Size) -> Self {
    size.to_string()
  }
}

impl std::fmt::Display for Size {
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match SIZE_UNITS
      .iter()
      .find(|(_, scale)| self.0.is_multiple_of(*scale))
    {
      Some((unit, scale)) => write!(formatter, "{}{unit}", self.0 / scale),
      None => write!(formatter, "{}", self.0),
    }
  }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(try_from = "i64", into = "i64")]
pub struct Percent(u8);

impl Percent {
  pub fn can_be_exceeded(self) -> bool {
    self.0 < 100
  }

  pub fn exceeded_by(self, used: u64, limit: u64) -> bool {
    u128::from(used) * 100 > u128::from(self.0) * u128::from(limit)
  }
}

impl TryFrom<i64> for Percent {
  type Error = InvalidPercent;

  fn try_from(number: i64) -> Result<Self, InvalidPercent> {
    u8::try_from(number)
      .ok()
      .filter(|&percent| percent <= 100)
      .map(Self)
      .ok_or(InvalidPercent(number))
  }
}

impl From<Percent> for i64 {
  fn from(percent: Percent) -> Self {
    percent.0.into()
  }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct HostConfig {
  #[serde(skip_serializing_if = "std::ops::Not::not")]
  pub clipboard: bool,
  #[serde(skip_serializing_if = "HostConfig::is_default_concurrency")]
  pub concurrency: usize,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub ports: Vec<u16>,
  #[serde(
    deserialize_with = "HostConfig::deserialize_sockets",
    skip_serializing_if = "BTreeMap::is_empty"
  )]
  pub sockets: BTreeMap<String, HostSocket>,
  /// Must stay last: TOML cannot express a bare value after a table.
  #[serde(skip_serializing_if = "BTreeMap::is_empty")]
  pub commands: BTreeMap<String, HostCommand>,
}

impl Default for HostConfig {
  fn default() -> Self {
    Self {
      clipboard: false,
      commands: BTreeMap::new(),
      concurrency: DEFAULT_HOST_CONCURRENCY,
      ports: Vec::new(),
      sockets: BTreeMap::new(),
    }
  }
}

impl HostConfig {
  pub fn has_commands(&self) -> bool {
    self.clipboard || !self.commands.is_empty()
  }

  pub fn has_ports(&self) -> bool {
    !self.ports.is_empty()
  }

  pub fn has_sockets(&self) -> bool {
    !self.sockets.is_empty()
  }

  pub fn is_empty(&self) -> bool {
    !self.has_commands() && !self.has_ports() && !self.has_sockets()
  }

  /// Each socket by name, with where it answers in the guest.
  pub fn socket_targets(&self) -> impl Iterator<Item = (PathBuf, &HostSocket)> {
    self
      .sockets
      .iter()
      .map(|(name, socket)| (socket.target(name), socket))
  }

  fn is_default_concurrency(concurrency: &usize) -> bool {
    *concurrency == DEFAULT_HOST_CONCURRENCY
  }

  /// A bad socket would otherwise fail out of sight in the guest relay.
  fn deserialize_sockets<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
  ) -> Result<BTreeMap<String, HostSocket>, D::Error> {
    let sockets = BTreeMap::<String, HostSocket>::deserialize(deserializer)?;
    let mut targets = BTreeSet::new();

    for (name, socket) in &sockets {
      if !is_socket_name(name) {
        return Err(serde::de::Error::custom(format!(
          "socket name `{name}` must be letters, digits, `-`, `_` and `.`, not starting with `.`"
        )));
      }

      let target = socket.target(name);
      // `socat` gives `,`, `:`, `!!`, quotes, backslashes and brackets in an address meanings of their own.
      if !target.is_absolute()
        || target
          .components()
          .any(|component| component == Component::ParentDir)
        || !target
          .to_string_lossy()
          .chars()
          .all(|character| character == '/' || is_name_character(character))
      {
        return Err(serde::de::Error::custom(format!(
          "socket `{name}`'s target `{}` must be an absolute path of letters, digits, `-`, `_`, `.` and `/`, \
           without `..`",
          target.display()
        )));
      }
      if let Some(target) = targets.replace(target) {
        return Err(serde::de::Error::custom(format!(
          "socket `{name}` shares its target `{}` with another socket",
          target.display()
        )));
      }
    }

    Ok(sockets)
  }
}

/// A relayed socket's permissions in the guest.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct SocketMode(u32);

impl SocketMode {
  pub const fn new(bits: u32) -> Self {
    Self(bits)
  }

  fn is_default(&self) -> bool {
    *self == Self::default()
  }
}

impl Default for SocketMode {
  fn default() -> Self {
    Self(0o660)
  }
}

impl std::str::FromStr for SocketMode {
  type Err = InvalidSocketMode;

  fn from_str(text: &str) -> Result<Self, InvalidSocketMode> {
    // `from_str_radix` takes a leading `+`.
    let digits = (3..=4).contains(&text.len()) && !text.starts_with('+');

    u32::from_str_radix(text, 8)
      .ok()
      .filter(|&bits| digits && bits <= 0o777)
      .map(Self)
      .ok_or_else(|| InvalidSocketMode(text.to_string()))
  }
}

impl TryFrom<String> for SocketMode {
  type Error = InvalidSocketMode;

  fn try_from(text: String) -> Result<Self, InvalidSocketMode> {
    text.parse()
  }
}

impl From<SocketMode> for String {
  fn from(mode: SocketMode) -> Self {
    mode.to_string()
  }
}

impl std::fmt::Display for SocketMode {
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(formatter, "{:04o}", self.0)
  }
}

impl std::fmt::Octal for SocketMode {
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    std::fmt::Octal::fmt(&self.0, formatter)
  }
}

fn is_socket_name(name: &str) -> bool {
  !name.is_empty() && !name.starts_with('.') && name.chars().all(is_name_character)
}

fn is_name_character(character: char) -> bool {
  character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
}

/// A host socket, relayed to `target` in the guest. It belongs to the `compostbin` group, which the
/// session's user is in.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HostSocket {
  pub source: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub target: Option<PathBuf>,
  #[serde(default, skip_serializing_if = "SocketMode::is_default")]
  pub mode: SocketMode,
}

impl HostSocket {
  pub fn new(source: impl Into<String>) -> Self {
    Self {
      source: source.into(),
      target: None,
      mode: SocketMode::default(),
    }
  }

  /// Where the socket `name` answers in the guest.
  pub fn target(&self, name: &str) -> PathBuf {
    self
      .target
      .clone()
      .unwrap_or_else(|| Path::new(crate::host::GUEST_SOCKETS_DIR).join(name))
  }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HostCommand {
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub arguments: bool,
  pub argv: Vec<String>,
  /// `--config` also refuses `--config=x`, and `-Z` also refuses `-Zx`.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub deny: Vec<String>,
  /// A pty merges stdout and stderr.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub tty: bool,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ImageConfig {
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub packages: Vec<String>,
  /// Run as the `claude` user.
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub run: Vec<String>,
  /// Run as root, after `packages` and before `run`.
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub run_as_root: Vec<String>,
}

impl ImageConfig {
  pub fn is_empty(&self) -> bool {
    self.packages.is_empty() && self.run.is_empty() && self.run_as_root.is_empty()
  }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PathEntry {
  #[serde(skip)]
  pub local: bool,
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub readonly: bool,
  pub source: String,
  /// A guest path; defaults to `/workspace/<basename>`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub target: Option<String>,
}

impl PathEntry {
  fn serialize_sorted_by_source<S: Serializer>(entries: &[PathEntry], serializer: S) -> Result<S::Ok, S::Error> {
    let mut sorted: Vec<&PathEntry> = entries.iter().collect();
    sorted.sort_by(|left, right| left.source.cmp(&right.source));
    sorted.serialize(serializer)
  }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProjectConfig {
  pub image: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub name: Option<String>,
}

impl Default for ProjectConfig {
  fn default() -> Self {
    Self {
      image: DEFAULT_IMAGE.to_string(),
      name: None,
    }
  }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct WatchdogConfig {
  /// Past this share of the host's open-file limit, the guest evicts its dentries and inodes, which hold host files
  /// open.
  pub host_open_files_percent: Percent,
}

impl Default for WatchdogConfig {
  fn default() -> Self {
    Self {
      host_open_files_percent: DEFAULT_WATCHDOG_HOST_OPEN_FILES_PERCENT,
    }
  }
}

impl WatchdogConfig {
  fn is_default(&self) -> bool {
    *self == Self::default()
  }
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorkspaceConfig {
  /// Mounted paths to hide from the guest. The last matching pattern takes precedence.
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub exclude: Vec<ExcludePattern>,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub roots: Vec<String>,
}

impl WorkspaceConfig {
  fn is_default(&self) -> bool {
    self.exclude.is_empty() && self.roots.is_empty()
  }
}

#[cfg(test)]
impl Manifest {
  /// No `..Default::default()`, so a new manifest field fails to compile here
  /// until it is documented.
  pub(crate) fn every_key() -> Self {
    Self {
      claude: ClaudeConfig {
        home: Some("~/home".to_string()),
        shared: vec!["agents".to_string()],
      },
      container: ContainerConfig {
        cpus: 4,
        disk: Size::gibibytes(8),
        env: vec!["TOKEN".to_string()],
        environment: [("MODE".to_string(), "fast".to_string())].into(),
        memory: Size::gibibytes(8),
        setup: vec!["true".to_string()],
      },
      host: HostConfig {
        clipboard: true,
        concurrency: 8,
        ports: vec![7001],
        sockets: [(
          "mcp".to_string(),
          HostSocket {
            source: "~/mcp.sock".to_string(),
            target: Some("/run/mcp.sock".into()),
            mode: SocketMode::new(0o600),
          },
        )]
        .into(),
        commands: [(
          "test".to_string(),
          HostCommand {
            arguments: true,
            argv: vec!["true".to_string()],
            deny: vec!["-Z".to_string()],
            tty: true,
          },
        )]
        .into(),
      },
      image: ImageConfig {
        packages: vec!["jq".to_string()],
        run: vec!["true".to_string()],
        run_as_root: vec!["true".to_string()],
      },
      paths: vec![PathEntry {
        local: false,
        readonly: true,
        source: "~/src".to_string(),
        target: Some("/src".to_string()),
      }],
      project: ProjectConfig {
        image: "image".to_string(),
        name: Some("name".to_string()),
      },
      watchdog: WatchdogConfig {
        host_open_files_percent: Percent(90),
      },
      workspace: WorkspaceConfig {
        exclude: vec![ExcludePattern::try_from("**/node_modules".to_string()).expect("the pattern should parse")],
        roots: vec!["~/workspace".to_string()],
      },
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use tempfile::TempDir;

  const FULL_MANIFEST: &str = r#"
[project]
image = "compostbin/base:latest"
name  = "compostbin"

[container]
cpus   = 4
disk   = "32G"
env    = ["ANTHROPIC_API_KEY", "GITHUB_TOKEN"]
memory = "8G"
setup  = ["./bin/setup"]

[workspace]
roots = ["~/workspace"]

[[paths]]
readonly = true
source   = "~/.cargo/registry"

[[paths]]
source = "~/code/vendor/libfoo"
target = "~/code/vendor/libfoo"

[claude]
shared = ["widgets"]

[image]
packages    = ["jq"]
run         = ["echo 'alias ll=\"ls -l\"' >> ~/.bashrc"]
run_as_root = ["install -d -o claude /opt/vendor"]
"#;

  const EXPECTED_RENDERING: &str = r#"[claude]
shared = ["widgets"]

[container]
disk = "32G"
env = ["ANTHROPIC_API_KEY", "GITHUB_TOKEN"]
setup = ["./bin/setup"]

[image]
packages = ["jq"]
run = ["""echo 'alias ll="ls -l"' >> ~/.bashrc"""]
run_as_root = ["install -d -o claude /opt/vendor"]

[[paths]]
readonly = true
source = "~/.cargo/registry"

[[paths]]
source = "~/code/vendor/libfoo"
target = "~/code/vendor/libfoo"

[project]
image = "compostbin/base:latest"
name = "compostbin"

[workspace]
roots = ["~/workspace"]
"#;

  const HOST_MANIFEST: &str = r#"
[host.commands.test]
argv = ["cargo", "nextest", "run", "--workspace"]

[host.commands.test-one]
arguments = true
argv = ["cargo", "nextest", "run"]
tty = true
"#;

  #[test]
  fn parses_host_commands_with_their_defaults() {
    let manifest: Manifest = toml::from_str(HOST_MANIFEST).expect("should parse");

    let exact = &manifest.host.commands["test"];
    assert_eq!(exact.argv, ["cargo", "nextest", "run", "--workspace"]);
    assert!(!exact.arguments, "arguments should be off unless asked for");
    assert!(!exact.tty, "a tty should be off unless asked for");

    let widened = &manifest.host.commands["test-one"];
    assert!(widened.arguments);
    assert!(widened.tty);
    assert_eq!(manifest.host.concurrency, DEFAULT_HOST_CONCURRENCY);
  }

  #[test]
  fn ports_default_empty() {
    let manifest: Manifest = toml::from_str(HOST_MANIFEST).expect("should parse");

    assert!(manifest.host.ports.is_empty());
    assert!(manifest.host.has_commands());
    assert!(!manifest.host.has_ports());
  }

  #[test]
  fn ports_alone_open_no_spool() {
    let manifest: Manifest = toml::from_str("[host]\nports = [7001, 7002]\n").expect("should parse");

    assert_eq!(manifest.host.ports, [7001, 7002]);
    assert!(manifest.host.has_ports());
    assert!(!manifest.host.has_commands(), "ports must not open the spool");

    let rendered = toml::to_string(&manifest).expect("should serialize");
    assert!(
      rendered.starts_with("[host]\nports = [7001, 7002]\n\n[project]"),
      "a table declaring only ports must still render: {rendered}"
    );
  }

  fn sockets_error(sockets: &str) -> String {
    toml::from_str::<Manifest>(sockets)
      .expect_err("the socket should be refused")
      .to_string()
  }

  #[test]
  fn sockets_alone_open_no_spool() {
    let manifest: Manifest = toml::from_str("[host.sockets.mcp]\nsource = \"~/mcp.sock\"\n").expect("should parse");

    assert_eq!(
      manifest.host.sockets,
      BTreeMap::from([("mcp".to_string(), HostSocket::new("~/mcp.sock"))])
    );
    assert!(manifest.host.has_sockets());
    assert!(!manifest.host.has_commands(), "sockets must not open the spool");

    let rendered = toml::to_string(&manifest).expect("should serialize");
    assert!(
      rendered.contains("[host.sockets.mcp]\nsource = \"~/mcp.sock\"\n"),
      "a table declaring only sockets must still render, without its defaults: {rendered}"
    );
  }

  #[test]
  fn puts_a_socket_in_the_guest_sockets_directory_unless_it_names_a_target() {
    let manifest: Manifest = toml::from_str(
      "[host.sockets.mcp]\nsource = \"~/mcp.sock\"\n\n[host.sockets.other]\nsource = \"/other.sock\"\ntarget = \"/run/other.sock\"\nmode = \"0600\"\n",
    )
    .expect("should parse");

    assert_eq!(
      manifest.host.sockets["mcp"].target("mcp"),
      Path::new("/run/compostbin/sockets/mcp")
    );
    assert_eq!(manifest.host.sockets["mcp"].mode, SocketMode::default());
    assert_eq!(
      manifest.host.sockets["other"].target("other"),
      Path::new("/run/other.sock")
    );
    assert_eq!(manifest.host.sockets["other"].mode, SocketMode::new(0o600));
  }

  #[test]
  fn a_socket_mode_reads_and_prints_as_octal() {
    assert_eq!("660".parse::<SocketMode>(), Ok(SocketMode::new(0o660)));
    assert_eq!(SocketMode::new(0o600).to_string(), "0600");
    assert_eq!(String::from(SocketMode::default()), "0660");
  }

  #[test]
  fn refuses_a_socket_name_unfit_for_a_file_name() {
    for name in ["../escape", ".hidden", "a/b", ""] {
      let error = sockets_error(&format!("[host.sockets.\"{name}\"]\nsource = \"/host.sock\"\n"));

      assert!(error.contains("socket name"), "{name}: {error}");
    }
  }

  #[test]
  fn refuses_a_target_socat_would_misread() {
    for target in [
      "relative.sock",
      "/a,b.sock",
      "/a:b.sock",
      "/a!!b.sock",
      "/a'b.sock",
      "/a b.sock",
      "/a(b).sock",
      "/run/compostbin/sockets/../../../etc/passwd",
    ] {
      let error = sockets_error(&format!(
        "[host.sockets.mcp]\nsource = \"/host.sock\"\ntarget = \"{target}\"\n"
      ));

      assert!(error.contains("absolute path"), "{target}: {error}");
    }
  }

  #[test]
  fn refuses_two_sockets_at_one_target() {
    let error = sockets_error(
      "[host.sockets.a]\nsource = \"/a.sock\"\ntarget = \"/run/compostbin/sockets/b\"\n\n[host.sockets.b]\nsource = \"/b.sock\"\n",
    );

    assert!(error.contains("shares its target"), "{error}");
  }

  #[test]
  fn refuses_a_mode_that_is_not_permissions() {
    for mode in ["rw", "0999", "10000", "66", "+660", "+66"] {
      let error = sockets_error(&format!(
        "[host.sockets.mcp]\nsource = \"/host.sock\"\nmode = \"{mode}\"\n"
      ));

      assert!(error.contains("octal permissions"), "{mode}: {error}");
    }
  }

  #[test]
  fn saves_ports_and_commands() {
    let temp = TempDir::new().expect("temp dir");
    let path = temp.path().join("compostbin.toml");
    let mut manifest: Manifest = toml::from_str(HOST_MANIFEST).expect("should parse");
    manifest.host.ports = vec![7001];

    manifest.save(&path).expect("save should succeed");

    let reloaded = Manifest::load(&path).expect("load should succeed");
    assert_eq!(reloaded.host.ports, [7001]);
    assert_eq!(reloaded.host.commands.len(), 2);
  }

  #[test]
  fn clipboard_alone_opens_the_spool() {
    let manifest: Manifest = toml::from_str("[host]\nclipboard = true\n").expect("should parse");

    assert!(manifest.host.has_commands());

    let rendered = toml::to_string(&manifest).expect("should serialize");
    assert!(rendered.contains("[host]\nclipboard = true\n"), "{rendered}");
  }

  #[test]
  fn renders_no_clipboard_unless_asked() {
    let manifest: Manifest = toml::from_str(HOST_MANIFEST).expect("should parse");

    assert!(
      !toml::to_string(&manifest)
        .expect("should serialize")
        .contains("clipboard")
    );
  }

  #[test]
  fn omits_empty_ports() {
    let manifest: Manifest = toml::from_str(HOST_MANIFEST).expect("should parse");

    let rendered = toml::to_string(&manifest).expect("should serialize");

    assert!(!rendered.contains("ports"), "{rendered}");
  }

  #[test]
  fn names_a_new_manifest_after_the_project_directory() {
    let manifest = Manifest::named_after(Path::new("/home/someone/code/my-project"));

    assert_eq!(manifest.project.name.as_deref(), Some("my-project"));
    assert_eq!(manifest.project.image, DEFAULT_IMAGE);
  }

  #[test]
  fn leaves_a_manifest_unnamed_when_the_directory_has_no_basename() {
    assert_eq!(Manifest::named_after(Path::new("/")).project.name, None);
  }

  #[test]
  fn saves_a_manifest_that_declares_host_commands() {
    let temp = TempDir::new().expect("temp dir");
    let path = temp.path().join("compostbin.toml");
    let manifest: Manifest = toml::from_str(HOST_MANIFEST).expect("should parse");

    manifest.save(&path).expect("save should succeed");

    let reloaded = Manifest::load(&path).expect("load should succeed");
    assert_eq!(reloaded.host.commands.len(), 2);
    assert_eq!(reloaded.host.commands["test"].argv, manifest.host.commands["test"].argv);
  }

  #[test]
  fn saves_and_loads() {
    let temp = TempDir::new().expect("temp dir");
    let path = temp.path().join(MANIFEST_RELATIVE_PATH);
    let manifest: Manifest = toml::from_str(FULL_MANIFEST).expect("manifest should parse");

    manifest.save(&path).expect("save should succeed");

    assert_eq!(
      std::fs::read_to_string(&path).expect("manifest should exist"),
      EXPECTED_RENDERING
    );
    assert_eq!(
      Manifest::load(&path)
        .expect("load should succeed")
        .project
        .name
        .as_deref(),
      Some("compostbin")
    );
  }

  #[test]
  fn loads_local_paths_beside_the_manifest() {
    let temp = TempDir::new().expect("temp dir");
    let path = temp.path().join(MANIFEST_RELATIVE_PATH);
    let manifest: Manifest = toml::from_str(FULL_MANIFEST).expect("manifest should parse");
    manifest.save(&path).expect("save should succeed");
    std::fs::write(
      local_path(&path),
      "[[paths]]\nreadonly = true\nsource = \"~/scratch\"\n",
    )
    .expect("local manifest should write");

    let loaded = Manifest::load(&path).expect("load should succeed");

    assert_eq!(loaded.paths.len(), 3);
    let local: Vec<&PathEntry> = loaded.paths.iter().filter(|entry| entry.local).collect();
    assert_eq!(local.len(), 1);
    assert_eq!(local[0].source, "~/scratch");
    assert!(local[0].readonly);
  }

  fn shared_and_local(shared: &str, local: &str) -> (TempDir, PathBuf) {
    let temp = TempDir::new().expect("temp dir");
    let path = temp.path().join(MANIFEST_RELATIVE_PATH);
    std::fs::create_dir_all(path.parent().expect("manifest dir")).expect("create manifest dir");
    std::fs::write(&path, shared).expect("manifest should write");
    std::fs::write(local_path(&path), local).expect("local manifest should write");
    (temp, path)
  }

  #[test]
  fn local_keys_replace_the_shared_ones_in_every_table() {
    let (_temp, path) = shared_and_local(
      FULL_MANIFEST,
      r#"
[claude]
home = "~/elsewhere-home"

[container]
cpus = 8
env  = ["OTHER_TOKEN"]

[host]
clipboard = true

[image]
packages = ["ripgrep"]

[project]
image = "mine:latest"

[workspace]
roots = ["~/elsewhere"]
"#,
    );

    let loaded = Manifest::load(&path).expect("load should succeed");

    assert_eq!(loaded.claude.home.as_deref(), Some("~/elsewhere-home"));
    assert_eq!(
      loaded.claude.shared,
      ["widgets"],
      "a key left out keeps the shared value"
    );
    assert_eq!(loaded.container.cpus, 8);
    assert_eq!(
      loaded.container.env,
      ["ANTHROPIC_API_KEY", "GITHUB_TOKEN", "OTHER_TOKEN"],
      "env gathers every file's names"
    );
    assert_eq!(loaded.container.memory, Size::gibibytes(8));
    assert_eq!(loaded.container.setup, ["./bin/setup"]);
    assert!(loaded.host.clipboard);
    assert_eq!(loaded.image.packages, ["ripgrep"], "a list is replaced, not extended");
    assert_eq!(loaded.image.run_as_root, ["install -d -o claude /opt/vendor"]);
    assert_eq!(loaded.project.image, "mine:latest");
    assert_eq!(loaded.project.name.as_deref(), Some("compostbin"));
    assert_eq!(loaded.workspace.roots, ["~/elsewhere"]);
  }

  #[test]
  fn sets_environment_variables_to_values() {
    let manifest: Manifest =
      toml::from_str("[container.environment]\nMODE = \"fast\"\n_UNDER = \"a=b\"\n").expect("should parse");

    assert_eq!(
      manifest.container.environment,
      [
        ("MODE".to_string(), "fast".to_string()),
        ("_UNDER".to_string(), "a=b".to_string()),
      ]
      .into()
    );
  }

  #[test]
  fn refuses_an_environment_variable_no_process_could_have() {
    for name in ["1ST", "A-B", "A B", "A=B", ""] {
      let error = toml::from_str::<Manifest>(&format!("[container.environment]\n\"{name}\" = \"x\"\n"))
        .expect_err("the name should be refused")
        .to_string();

      assert!(error.contains("must be letters"), "{name}: {error}");
    }
    let error = toml::from_str::<Manifest>("[container.environment]\nMODE = \"a\\u0000b\"\n")
      .expect_err("the value should be refused")
      .to_string();
    assert!(error.contains("NUL"), "{error}");
  }

  #[test]
  fn refuses_an_environment_variable_compostbin_sets() {
    for name in RESERVED_VARIABLES {
      for manifest in [
        format!("[container.environment]\n{name} = \"x\"\n"),
        format!("[container]\nenv = [\"{name}\"]\n"),
      ] {
        let error = toml::from_str::<Manifest>(&manifest)
          .expect_err("the name should be refused")
          .to_string();

        assert!(error.contains("is set by compostbin"), "{manifest}: {error}");
      }
    }
  }

  #[test]
  fn a_local_environment_variable_replaces_only_that_variable() {
    let (_temp, path) = shared_and_local(
      "[container.environment]\nKEPT = \"shared\"\nMODE = \"shared\"\n",
      "[container.environment]\nMODE = \"local\"\n",
    );

    let loaded = Manifest::load(&path).expect("load should succeed");

    assert_eq!(
      loaded.container.environment,
      [
        ("KEPT".to_string(), "shared".to_string()),
        ("MODE".to_string(), "local".to_string()),
      ]
      .into()
    );
  }

  const SOCKET_MANIFEST: &str =
    "[host.sockets.mcp]\nsource = \"~/mcp.sock\"\ntarget = \"/run/mcp.sock\"\nmode = \"0600\"\n";

  #[test]
  fn a_local_socket_key_replaces_only_that_key() {
    let (_temp, path) = shared_and_local(
      SOCKET_MANIFEST,
      "[host.sockets.mcp]\nsource = \"~/elsewhere/mcp.sock\"\n\n[host.sockets.mine]\nsource = \"~/mine.sock\"\n",
    );

    let sockets = Manifest::load(&path)
      .expect("load should succeed")
      .host
      .sockets;

    assert_eq!(
      sockets["mcp"],
      HostSocket {
        source: "~/elsewhere/mcp.sock".to_string(),
        target: Some("/run/mcp.sock".into()),
        mode: SocketMode::new(0o600),
      }
    );
    assert_eq!(sockets["mine"], HostSocket::new("~/mine.sock"));
  }

  #[test]
  fn a_local_socket_may_leave_out_its_source() {
    let (_temp, path) = shared_and_local(SOCKET_MANIFEST, "[host.sockets.mcp]\nmode = \"0660\"\n");

    let sockets = Manifest::load(&path)
      .expect("load should succeed")
      .host
      .sockets;

    assert_eq!(sockets["mcp"].source, "~/mcp.sock");
    assert_eq!(sockets["mcp"].mode, SocketMode::default());
  }

  #[test]
  fn a_local_socket_is_checked_against_the_shared_ones() {
    let (_temp, path) = shared_and_local(
      SOCKET_MANIFEST,
      "[host.sockets.other]\nsource = \"/other.sock\"\ntarget = \"/run/mcp.sock\"\n",
    );

    let error = Manifest::load(&path)
      .expect_err("two sockets at one target")
      .to_string();

    assert!(error.contains("shares its target"), "{error}");
  }

  #[test]
  fn a_mistake_in_a_shared_socket_names_the_shared_manifest() {
    let (_temp, path) = shared_and_local(
      "[host.sockets.mcp]\nsource = \"~/mcp.sock\"\nmode = \"rw\"\n",
      "[host.sockets.mcp]\nsource = \"~/elsewhere/mcp.sock\"\n",
    );

    let error = Manifest::load(&path).expect_err("a bad mode").to_string();

    assert!(error.contains("compostbin.toml"), "{error}");
  }

  #[test]
  fn a_local_host_command_replaces_the_shared_one_whole() {
    let (_temp, path) = shared_and_local(
      HOST_MANIFEST,
      "[host.commands.test]\nargv = [\"just\", \"test\"]\n\n[host.commands.lint]\nargv = [\"just\", \"lint\"]\n",
    );

    let loaded = Manifest::load(&path).expect("load should succeed");
    let commands = &loaded.host.commands;

    assert_eq!(commands["test"].argv, ["just", "test"]);
    assert!(!commands["test-one"].argv.is_empty(), "an unnamed command stays");
    assert!(commands.contains_key("lint"));
  }

  #[test]
  fn a_mistake_in_the_local_manifest_names_it() {
    let (_temp, path) = shared_and_local(
      "[project]\nimage = \"compostbin/base:latest\"\n",
      "[container]\ncpu = 8\n",
    );

    let error = Manifest::load(&path).expect_err("an unknown key should be refused");

    assert!(
      error.to_string().contains("compostbin.local.toml"),
      "error should name the local manifest: {error}"
    );
  }

  #[test]
  fn records_a_path_in_only_the_file_it_belongs_to() {
    let local = "[container]\ncpus = 4\n";
    let (_temp, path) = shared_and_local(FULL_MANIFEST, local);
    let entry = |local| PathEntry {
      local,
      readonly: false,
      source: "~/scratch".to_string(),
      target: None,
    };

    record_path(&path, &entry(true)).expect("record should succeed");

    assert_eq!(std::fs::read_to_string(&path).expect("manifest"), FULL_MANIFEST);
    let rewritten = std::fs::read_to_string(local_path(&path)).expect("local manifest");
    assert!(
      rewritten.contains("cpus = 4"),
      "a key set to its default still overrides the shared manifest: {rewritten}"
    );

    record_path(&path, &entry(false)).expect("record should succeed");

    let loaded = Manifest::load(&path).expect("load should succeed");
    let scratch: Vec<bool> = loaded
      .paths
      .iter()
      .filter(|entry| entry.source == "~/scratch")
      .map(|entry| entry.local)
      .collect();
    assert_eq!(scratch, [false, true]);
  }

  #[test]
  fn records_a_path_beside_host_commands() {
    let (_temp, path) = shared_and_local(&format!("[host]\nconcurrency = 2\n{HOST_MANIFEST}"), "");

    record_path(
      &path,
      &PathEntry {
        local: false,
        readonly: true,
        source: "~/scratch".to_string(),
        target: None,
      },
    )
    .expect("record should succeed");

    let loaded = Manifest::load(&path).expect("the rewritten manifest should load");
    assert_eq!(loaded.host.concurrency, 2);
    assert!(loaded.host.commands.contains_key("test"));
    assert_eq!(loaded.paths.len(), 1);
  }

  #[test]
  fn loads_defaults_without_a_manifest() {
    let temp = TempDir::new().expect("temp dir");

    let loaded = Manifest::load(&temp.path().join(MANIFEST_RELATIVE_PATH)).expect("load should succeed");

    assert_eq!(loaded.project.image, DEFAULT_IMAGE);
    assert_eq!(loaded.project.name, None);
    assert_eq!(loaded.container, ContainerConfig::default());
  }

  #[test]
  fn loads_a_local_manifest_without_a_shared_one() {
    let temp = TempDir::new().expect("temp dir");
    let path = temp.path().join(MANIFEST_RELATIVE_PATH);
    std::fs::create_dir_all(path.parent().expect("manifest dir")).expect("create manifest dir");
    std::fs::write(
      local_path(&path),
      "[container]\ncpus = 8\n\n[[paths]]\nsource = \"~/scratch\"\n",
    )
    .expect("local manifest should write");

    let loaded = Manifest::load(&path).expect("load should succeed");

    assert_eq!(loaded.container.cpus, 8);
    assert_eq!(loaded.container.memory, DEFAULT_CONTAINER_MEMORY);
    assert_eq!(loaded.paths.len(), 1);
    assert!(loaded.paths[0].local);
  }

  #[test]
  fn load_names_an_unreadable_manifest() {
    let temp = TempDir::new().expect("temp dir");
    let path = temp.path().join(MANIFEST_RELATIVE_PATH);
    std::fs::create_dir_all(&path).expect("a directory where the manifest goes");

    let error = Manifest::load(&path).expect_err("a directory is not a manifest");

    assert!(
      error.to_string().contains("compostbin.toml"),
      "error should name the manifest: {error}"
    );
  }

  #[test]
  fn parses_all_keys() {
    let manifest: Manifest = toml::from_str(FULL_MANIFEST).expect("manifest should parse");

    assert_eq!(manifest.project.image, "compostbin/base:latest");
    assert_eq!(manifest.project.name.as_deref(), Some("compostbin"));

    assert_eq!(manifest.container.cpus, 4);
    assert_eq!(manifest.container.disk, Size::gibibytes(32));
    assert_eq!(manifest.container.env, ["ANTHROPIC_API_KEY", "GITHUB_TOKEN"]);
    assert_eq!(manifest.container.memory, Size::gibibytes(8));
    assert_eq!(manifest.container.setup, ["./bin/setup"]);

    assert_eq!(manifest.workspace.roots, ["~/workspace"]);

    assert!(manifest.paths[0].readonly);
    assert_eq!(manifest.paths[0].source, "~/.cargo/registry");
    assert_eq!(manifest.paths[0].target, None);
    assert!(!manifest.paths[1].readonly);
    assert_eq!(manifest.paths[1].source, "~/code/vendor/libfoo");
    assert_eq!(manifest.paths[1].target.as_deref(), Some("~/code/vendor/libfoo"));
    assert_eq!(manifest.paths.len(), 2);

    assert_eq!(manifest.claude.home, None);
    assert_eq!(manifest.claude.shared, ["widgets"]);

    assert_eq!(manifest.image.packages, ["jq"]);
    assert_eq!(manifest.image.run.len(), 1);
    assert_eq!(manifest.image.run_as_root, ["install -d -o claude /opt/vendor"]);
  }

  #[test]
  fn user_config_takes_claude_shared() {
    let config: UserConfig = toml::from_str("[claude]\nshared = [\"widgets\"]\n").expect("config should parse");

    assert_eq!(config.claude.shared, ["widgets"]);
  }

  #[test]
  fn user_config_turns_the_keychain_on() {
    assert!(!UserConfig::default().claude.keychain);

    let config: UserConfig = toml::from_str("[claude]\nkeychain = true\n").expect("config should parse");

    assert!(config.claude.keychain);
  }

  #[test]
  fn user_config_turns_the_clipboard_on() {
    assert!(!UserConfig::default().host.clipboard);

    let config: UserConfig = toml::from_str("[host]\nclipboard = true\n").expect("config should parse");

    assert!(config.host.clipboard);
  }

  #[test]
  fn user_config_refuses_project_settings() {
    assert!(toml::from_str::<UserConfig>("[container]\ncpus = 8\n").is_err());
    assert!(toml::from_str::<UserConfig>("[claude]\nhome = \"~/home\"\n").is_err());
    assert!(toml::from_str::<UserConfig>("[host.commands.test]\nargv = [\"true\"]\n").is_err());
  }

  #[test]
  fn user_config_refuses_a_variable_compostbin_sets() {
    assert!(toml::from_str::<UserConfig>("[container]\nenv = [\"IS_SANDBOX\"]\n").is_err());
    assert!(toml::from_str::<UserConfig>("[container.environment]\nIS_SANDBOX = \"0\"\n").is_err());
  }

  #[test]
  fn env_gathers_the_user_configs_and_every_manifests_names() {
    let (_temp, path) = shared_and_local(
      "[container]\nenv = [\"SHARED\", \"USER\"]\n",
      "[container]\nenv = [\"LOCAL\"]\n",
    );

    let loaded =
      Manifest::load_with(&path, &user_config("[container]\nenv = [\"USER\"]\n")).expect("load should succeed");

    assert_eq!(loaded.container.env, ["USER", "SHARED", "LOCAL"]);
  }

  #[test]
  fn exclude_concatenates_every_files_patterns_in_order() {
    let (_temp, path) = shared_and_local(
      "[workspace]\nexclude = [\"tmp\", \"**/node_modules\"]\n",
      "[workspace]\nexclude = [\"!tmp\", \"tmp\"]\n",
    );
    let user = user_config("[workspace]\nexclude = [\"**/node_modules\"]\n");

    let loaded = Manifest::load_with(&path, &user).expect("load should succeed");

    let patterns: Vec<String> = loaded
      .workspace
      .exclude
      .iter()
      .map(ToString::to_string)
      .collect();
    assert_eq!(
      patterns,
      ["**/node_modules", "tmp", "**/node_modules", "!tmp", "tmp"],
      "duplicates are kept, because the last matching pattern takes precedence"
    );
  }

  #[test]
  fn an_invalid_exclude_pattern_names_its_file() {
    let (_temp, path) = shared_and_local("", "[workspace]\nexclude = [\"../sibling\"]\n");

    let error = Manifest::load(&path).expect_err("`..` should be refused");

    assert!(error.to_string().contains("compostbin.local.toml"), "{error}");
  }

  #[test]
  fn each_variable_takes_the_value_of_the_last_file_naming_it() {
    let (_temp, path) = shared_and_local(
      "[container]\nenv = [\"PASSED\"]\n\n[container.environment]\nSHARED = \"shared\"\nLOCAL = \"shared\"\n",
      "[container.environment]\nLOCAL = \"local\"\n",
    );
    let user = user_config("[container.environment]\nUSER = \"user\"\nSHARED = \"user\"\nPASSED = \"user\"\n");

    let loaded = Manifest::load_with(&path, &user).expect("load should succeed");

    assert_eq!(
      loaded.container.environment,
      [
        ("LOCAL".to_string(), "local".to_string()),
        ("SHARED".to_string(), "shared".to_string()),
        ("USER".to_string(), "user".to_string()),
      ]
      .into(),
      "`PASSED` comes from the host, as the manifest passes it through"
    );
    assert_eq!(loaded.container.env, ["PASSED"]);
  }

  #[test]
  fn a_local_pass_through_wins_over_a_shared_value() {
    let (_temp, path) = shared_and_local(
      "[container.environment]\nMODE = \"shared\"\n",
      "[container]\nenv = [\"MODE\"]\n",
    );

    let loaded = Manifest::load(&path).expect("load should succeed");

    assert!(loaded.container.environment.is_empty());
    assert_eq!(loaded.container.env, ["MODE"]);
  }

  fn user_config(text: &str) -> UserConfig {
    toml::from_str(text).expect("config should parse")
  }

  const USER_DEFAULTS: &str = "[host]\nconcurrency = 2\n\n[watchdog]\nhost_open_files_percent = 90\n";

  #[test]
  fn user_config_sets_defaults_a_manifest_leaves_out() {
    let (_temp, path) = shared_and_local("", "");

    let loaded = Manifest::load_with(&path, &user_config(USER_DEFAULTS)).expect("load should succeed");

    assert_eq!(loaded.host.concurrency, 2);
    assert_eq!(loaded.watchdog.host_open_files_percent, Percent(90));
  }

  #[test]
  fn a_manifest_overrides_the_user_configs_defaults() {
    let (_temp, path) = shared_and_local(
      "[watchdog]\nhost_open_files_percent = 75\n",
      "[host]\nconcurrency = 4\n",
    );

    let loaded = Manifest::load_with(&path, &user_config(USER_DEFAULTS)).expect("load should succeed");

    assert_eq!(loaded.host.concurrency, 4, "the local manifest wins");
    assert_eq!(
      loaded.watchdog.host_open_files_percent, DEFAULT_WATCHDOG_HOST_OPEN_FILES_PERCENT,
      "a manifest that sets the built-in default still wins"
    );
  }

  #[test]
  fn user_config_ports_join_the_manifests() {
    let (_temp, path) = shared_and_local("[host]\nports = [7002, 7003]\n", "");

    let loaded =
      Manifest::load_with(&path, &user_config("[host]\nports = [7001, 7002]\n")).expect("load should succeed");

    assert_eq!(loaded.host.ports, [7002, 7003, 7001]);
  }

  #[test]
  fn a_parsed_profile_takes_the_user_config_too() {
    let (_temp, path) = shared_and_local("[host]\nconcurrency = 4\n", "");
    let user = user_config("[host]\nconcurrency = 2\nports = [7001]\n\n[watchdog]\nhost_open_files_percent = 90\n");

    let parsed = Manifest::parse(&path, &user).expect("parse should succeed");

    assert_eq!(parsed.host.concurrency, 4);
    assert_eq!(parsed.host.ports, [7001]);
    assert_eq!(parsed.watchdog.host_open_files_percent, Percent(90));
  }

  const USER_SOCKET: &str = "[host.sockets.astaroth]\nsource = \"~/astaroth.sock\"\n";

  fn load_with_user_socket(shared: &str, local: &str) -> Result<Manifest, ManifestError> {
    let (_temp, path) = shared_and_local(shared, local);
    Manifest::load_with(&path, &user_config(USER_SOCKET))
  }

  #[test]
  fn user_config_sockets_join_the_manifests() {
    let loaded = load_with_user_socket(SOCKET_MANIFEST, "").expect("load should succeed");

    assert_eq!(loaded.host.sockets.keys().collect::<Vec<_>>(), ["astaroth", "mcp"]);
    assert_eq!(loaded.host.sockets["astaroth"], HostSocket::new("~/astaroth.sock"));
  }

  #[test]
  fn a_manifest_may_declare_the_user_configs_socket_as_it_is() {
    let loaded = load_with_user_socket(USER_SOCKET, "").expect("the same socket is no conflict");

    assert_eq!(loaded.host.sockets.len(), 1);
  }

  #[test]
  fn refuses_a_socket_the_user_config_declares_differently() {
    let error = load_with_user_socket("", "[host.sockets.astaroth]\nsource = \"~/other.sock\"\n")
      .expect_err("two sockets by one name should be refused")
      .to_string();

    assert!(error.contains("socket `astaroth` differs"), "{error}");
  }

  #[test]
  fn refuses_a_socket_at_the_user_configs_target() {
    let error = load_with_user_socket(
      "[host.sockets.other]\nsource = \"~/other.sock\"\ntarget = \"/run/compostbin/sockets/astaroth\"\n",
      "",
    )
    .expect_err("two sockets at one target should be refused")
    .to_string();

    assert!(
      error.contains("socket `other` shares its target with socket `astaroth`"),
      "{error}"
    );
  }

  #[test]
  fn user_config_refuses_a_socket_unfit_for_a_file_name() {
    assert!(toml::from_str::<UserConfig>("[host.sockets.\".hidden\"]\nsource = \"/a.sock\"\n").is_err());
  }

  #[test]
  fn manifest_refuses_keychain() {
    assert!(toml::from_str::<Manifest>("[claude]\nkeychain = true\n").is_err());
  }

  #[test]
  fn says_nothing_about_sharing_until_a_project_adds_something() {
    let rendered = toml::to_string(&Manifest::default()).expect("manifest should serialize");

    assert!(
      !rendered.contains("shared"),
      "the host's own settings are shared without being named: {rendered}"
    );
  }

  #[test]
  fn renders_only_the_image_by_default() {
    assert_eq!(
      toml::to_string(&Manifest::default()).expect("manifest should serialize"),
      "[project]\nimage = \"compostbin/base:latest\"\n"
    );
  }

  #[test]
  fn renders_a_value_that_differs_from_its_default() {
    let manifest: Manifest = toml::from_str(
      "[container]\ncpus = 2\ndisk = \"16G\"\nmemory = \"4G\"\n[host]\nclipboard = true\nconcurrency = 2\n",
    )
    .expect("manifest should parse");

    let rendered = toml::to_string(&manifest).expect("manifest should serialize");

    for line in ["cpus = 2", "disk = \"16G\"", "memory = \"4G\"", "concurrency = 2"] {
      assert!(rendered.contains(line), "{line} should survive: {rendered}");
    }
  }

  #[test]
  fn round_trips() {
    let parsed: Manifest = toml::from_str(FULL_MANIFEST).expect("manifest should parse");
    let rendered = toml::to_string(&parsed).expect("manifest should serialize");
    let reparsed: Manifest = toml::from_str(&rendered).expect("rendered manifest should parse");

    assert_eq!(rendered, EXPECTED_RENDERING);
    assert_eq!(reparsed.container.env, ["ANTHROPIC_API_KEY", "GITHUB_TOKEN"]);
    assert_eq!(reparsed.paths[0].source, "~/.cargo/registry");
    assert_eq!(reparsed.paths[1].target.as_deref(), Some("~/code/vendor/libfoo"));
  }

  #[test]
  fn rejects_unknown_key() {
    let error =
      toml::from_str::<Manifest>("[project]\nimagee = \"typo\"\n").expect_err("unknown key should be rejected");

    assert!(
      error.to_string().contains("imagee"),
      "error should name the offending key: {error}"
    );
  }

  #[test]
  fn sorts_paths_by_source() {
    let unsorted = r#"
[[paths]]
source = "~/z-last"

[[paths]]
source = "~/a-first"
"#;
    let parsed: Manifest = toml::from_str(unsorted).expect("manifest should parse");
    let rendered = toml::to_string(&parsed).expect("manifest should serialize");

    let sources: Vec<&str> = rendered
      .lines()
      .filter(|line| line.starts_with("source = "))
      .collect();
    assert_eq!(sources, [r#"source = "~/a-first""#, r#"source = "~/z-last""#]);
  }

  #[test]
  fn reads_the_size_forms_a_manifest_uses() {
    for (text, bytes) in [("8G", 8 << 30), ("512M", 512 << 20), ("1024k", 1 << 20), ("2048", 2048)] {
      assert_eq!(text.parse::<Size>().map(Size::bytes), Ok(bytes), "{text}");
    }
  }

  #[test]
  fn writes_a_size_back_the_way_it_reads() {
    for text in ["8G", "512M", "1536K", "1000"] {
      assert_eq!(
        text
          .parse::<Size>()
          .expect("a size should parse")
          .to_string(),
        text
      );
    }
  }

  #[test]
  fn refuses_what_is_not_a_size() {
    for text in ["", "lots", "8GB", "8T", "0", "-1G"] {
      assert!(text.parse::<Size>().is_err(), "{text:?} should not parse");
    }

    for key in ["disk", "memory"] {
      let error =
        toml::from_str::<Manifest>(&format!("[container]\n{key} = \"8GB\"\n")).expect_err("8GB is not a size");

      assert!(error.to_string().contains("\"8GB\" is not a size"), "{error}");
    }
  }

  #[test]
  fn reads_and_writes_a_percentage() {
    for number in [0u8, 75, 100] {
      let text = format!("[watchdog]\nhost_open_files_percent = {number}\n");
      let manifest: Manifest = toml::from_str(&text).expect("a percentage should parse");

      assert_eq!(manifest.watchdog.host_open_files_percent, Percent(number));
    }

    let manifest: Manifest = toml::from_str("[watchdog]\nhost_open_files_percent = 90\n").expect("parse");
    assert!(
      toml::to_string(&manifest)
        .expect("serialize")
        .contains("[watchdog]\nhost_open_files_percent = 90")
    );
  }

  #[test]
  fn refuses_what_is_not_a_percentage() {
    for number in [-1, 101, 1000] {
      assert!(
        Percent::try_from(number).is_err(),
        "{number} should not be a percentage"
      );
    }

    let error =
      toml::from_str::<Manifest>("[watchdog]\nhost_open_files_percent = 101\n").expect_err("101 is not a percentage");
    assert!(error.to_string().contains("101 is not a percentage"), "{error}");

    toml::from_str::<Manifest>("[watchdog]\nhost_open_files_percent = \"75%\"\n")
      .expect_err("a string is not a number");
  }

  #[test]
  fn a_percentage_is_exceeded_only_by_more_than_its_share() {
    assert!(!Percent(75).exceeded_by(750, 1000), "reaching it is not exceeding it");
    assert!(Percent(75).exceeded_by(751, 1000));
    assert!(Percent(0).exceeded_by(1, 1000), "anything at all exceeds 0");
    assert!(
      !Percent(100).exceeded_by(1000, 1000),
      "nothing exceeds 100, so the watchdog never evicts"
    );
  }

  #[test]
  fn applies_defaults() {
    let manifest: Manifest = toml::from_str("").expect("empty manifest should parse");

    assert_eq!(manifest.project.image, "compostbin/base:latest");
    assert_eq!(manifest.project.name, None);

    assert_eq!(manifest.container.cpus, 4);
    assert_eq!(manifest.container.disk, Size::gibibytes(8));
    assert_eq!(manifest.container.env, [] as [String; 0]);
    assert_eq!(manifest.container.memory, Size::gibibytes(8));
    assert_eq!(manifest.container.setup, [] as [String; 0]);

    assert_eq!(manifest.watchdog.host_open_files_percent, Percent(75));

    assert_eq!(manifest.workspace.roots, [] as [String; 0]);
    assert_eq!(manifest.paths.len(), 0);

    assert_eq!(
      manifest.claude.home, None,
      "an unset home is what makes the session's home per project"
    );
    assert_eq!(
      manifest.claude.shared,
      [] as [String; 0],
      "a project adds to the host's own settings rather than restating them"
    );

    assert!(
      manifest.image.is_empty(),
      "a project with no additions runs the base image itself"
    );
  }
}
