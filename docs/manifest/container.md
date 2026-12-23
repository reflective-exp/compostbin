# The container and its image

Changes take effect when the container is next created; `[image]` changes also
need `compostbin build`.

## [project]

``` toml
[project]
image = "compostbin/base:latest"
name  = "my-project"
```

- `image` (`"compostbin/base:latest"`): the base image.
- `name` (the project directory's name): names the container and its state.

## [container]

``` toml
[container]
cpus   = 4
disk   = "8G"
env    = ["GITHUB_TOKEN"]
memory = "8G"
setup  = ["direnv allow"]

[container.environment]
RUST_LOG = "info"
```

- `cpus` (`4`).
- `disk` (`"8G"`): capacity of the root filesystem and, separately, of the disk
  that stores [excluded paths](mounts.md#excluding-paths), in the same form as
  `memory`. Sparse, so the host stores only what is written. Does not apply to
  `compostbin build`.
- `env` (`[]`): names of host environment variables passed through. Neither
  this nor `environment` may set reserved variables (`CLAUDE_CONFIG_DIR`,
  `IS_SANDBOX`, or `WAYLAND_DISPLAY`). May be used to inject secrets from the
  host that are not checked into git.
- `environment` (`{}`): variables set in container sessions, including setup
  lines and Claude. Variables named in both `env` and `environment` resolve to
  the `environment` version, unless a later file names them in `env`. Files
  merge in order: [global configuration](claude.md#global-configuration),
  manifest, [local manifest](local.md). Secrets should only be set here from
  gitignore'd local manifest files.
- `memory` (`"8G"`): a number with an optional `G`, `M` or `K` suffix, or a
  bare byte count.
- `setup` (`[]`): shell lines run as `claude` in the project directory when the
  container is created, before Claude. A failing line stops the session.

[Local overrides](local.md) may replace any of these, and add to `env`.

## [watchdog]

Checks the host every few seconds while a session runs.

``` toml
[watchdog]
host_open_files_percent = 75
```

- `host_open_files_percent` (`75`): once the host's open files pass this
  percentage of its limit (`kern.num_files` of `kern.maxfiles`), the guest
  evicts its cached dentries and inodes. The host keeps a file open for each
  shared file or directory the guest has cached, so a session that reads a
  large tree can otherwise exhaust the host's limit, and then every process on
  the host fails to open files. A whole number from 0 to 100; `100` never
  evicts. The global config's `[watchdog] host_open_files_percent` sets the
  default.

## [image]

This project's additions to the shared base. Any entry means a derived image,
built by `compostbin build`.

``` toml
[image]
packages    = ["ca-certificates", "direnv"]
run_as_root = ["update-ca-certificates"]
run         = ["""echo 'eval "$(direnv hook bash)"' >> ~/.bashrc"""]
```

Run in this order:

- `packages` (`[]`): Debian packages, `apt-get install`ed as root.
- `run_as_root` (`[]`): shell lines run as root, for what only root can do.
- `run` (`[]`): shell lines run as the `claude` user. Anything touching `~`
  belongs here.
