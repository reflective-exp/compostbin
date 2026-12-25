# Changelog

## Unreleased

- Send an OSC 9 desktop notification when a `build` of 30 seconds or more
  finishes or fails.

## v0.36.0

- Emit OSC 9;4 progress sequences during `build`, for downloads and build steps.
- Show download progress for the kernel.
- Download the kernel with `ureq` instead of `curl`.

## v0.35.0

- Add `[workspace] exclude`, a list of patterns for files and directories that
  should not be mounted in the guest, such as `**/node_modules`. The guest sees
  empty, writable files and directories instead; these are discarded when the
  container exits. This config may be set in project manifests, local manifests,
  or global config.
- Update containerization-framework to 0.19.0, which uses Containerization
  0.61.0 and its `vminit:0.61.0` init image.
- Verify downloaded kernel archives against the SHA256 digest pinned by
  Containerization, prior to unpacking.

## v0.34.0

- The global config file, `~/.config/compostbin/config.toml`, now supports more
  settings:
  - `[host] concurrency` and `[watchdog] host_open_files_percent` set defaults
    for every project. A project's manifest can override them.
  - Ports listed in `[host] ports` are forwarded in every session, in addition
    to any ports configured in a project.
  - Sockets declared under `[host.sockets.<name>]` are relayed in every
    session, in addition to the project's sockets. If a project declares a
    socket with the same name but different settings, or puts a different
    socket at the same path, the session refuses to start.
  - `[container] env` and `[container.environment]` are combined with the
    project's settings. If more than one file sets the same variable, the
    local manifest takes precedence over the project manifest, which takes
    precedence over the global config.
  - `[container] env` in a local manifest now adds to the project's list
    instead of replacing it.

## v0.33.0

- A watchdog evicts the guest's cached dentries and inodes whenever the host's
  open files pass `[watchdog] host_open_files_percent` of `kern.maxfiles` (`75`
  by default; `100` never). The host keeps a file open for each shared file the
  guest has cached, so one session reading a large tree could exhaust the
  host's limit, and then every process on the host failed to open files.

## v0.32.0

- A `[host.sockets]` `source` expands host environment variables: `$NAME`,
  `${NAME}` or `${NAME:-default}`. An unset variable without a default stops
  the container from starting, and `compostbin doctor` fails the socket check.

## v0.31.1

- Raise the guest's inotify limits to 8192 instances, 1048576 watches and
  65536 queued events, and `vm.max_map_count` to 1048576.

## v0.31.0

- Update containerization-framework to 0.18.
- Boot the Containerization 0.60.0 init image.

## v0.30.0

- Host commands can no longer take the session's terminal or its input.
  - A host command that prompts on `/dev/tty` now fails instead.
- Closing the terminal, or interrupting compostbin, also ends running host
  commands, including those with `tty = true`.

## v0.29.1

- Update containerization-framework to 0.15.
  - Errors thrown by Swift are a new `Error` variant.
  - Async APIs now must be driven explicitly, though we use the blocking
    versions.

## v0.29.0

- Control sockets are named by a hash of the container name, and
  `compostbin clean` removes those of ended sessions.

## v0.28.0

- With `[host] clipboard`, an image on the host clipboard can be pasted into
  Claude with Ctrl+V.

## v0.27.0

- `.config/compostbin.toml` is optional. Without it, every key uses its
  default, the project is named after its directory, and
  `.config/compostbin.local.toml` still applies.

## v0.26.0

- Update containerization-framework to v0.13.0.
- Boot the Containerization 0.57.0 init image.

## v0.25.0

- Update containerization-framework to v0.12.0.
- Boot the Containerization 0.55.0 init image.

## v0.24.0

- `[host] clipboard` may be set globally in `~/.config/compostbin/config.toml`.
- With `[claude] keychain`, running sessions receive tokens refreshed on the
  host or by other sessions.

## v0.23.0

- `clean` also sweeps the shared image store: container directories whose
  session or build has exited, unpacked rootfs files no image uses,
  unreferenced blobs (skipped while a build runs), and build-cache records
  whose image is gone.
- Add `[container] disk` (default `"8G"`) to size the container's root
  filesystem.

## v0.22.0

- Add `[container.environment]` to set variables in container sessions
  (vs `[container] env`, which passes through host vars). A variable named
  in both takes its value from `environment`.
- Refuse reserved variables in `[container] env`.

## v0.21.0

- Update containerization-framework to v0.11.0.
- Boot the Containerization 0.54.0 init image.
- `build` removes kernels and init images older than its own from the image
  store, keeping newer ones for another compostbin sharing it.

## v0.20.0

- Add `[host.sockets.<name>]`, relaying a host Unix socket into the guest at
  its `target` (default `/run/compostbin/sockets/<name>`) with its `mode`,
  owned by a new `compostbin` group the session's user is in. An MCP server on
  a socket runs as a stdio server through `socat`. The guest half and the
  group are in the image, so run `compostbin build` before using sockets.
- `doctor` reports sockets with nothing listening behind them.
- A new session waits up to 5s for the guest relay's sockets before running
  anything.

## v0.19.0

- Add `[claude] keychain` to `~/.config/compostbin/config.toml`, defaulted to
  `false`. With `keychain`, save the session's Claude token back to the Keychain
  when a login or refresh in the container leaves it newer than the Keychain's.
  - Copy only the Claude login between the Keychain and the session, leaving
    each side's MCP tokens.
- `doctor` fails credentials that hold no Claude login.
- `doctor` fails a manifest setting a retired key, instead of erroring before
  any check. `doctor --fix` moves `[claude] keychain` and `seed_from_keychain`
  to `~/.config/compostbin/config.toml`.
- `init` writes only `[project] image` and `name`.
- `.config/compostbin.local.toml` takes every manifest key, not only
  `[container]` and `[[paths]]`.
- `add` changes only the file it records in, keeping the other keys that file
  sets.

### Breaking

- Remove `[claude] seed_from_keychain`.

## v0.18.0

- Honor the host's `CLAUDE_CONFIG_DIR`: share settings from it, install skills
  into it, and seed credentials from the Keychain item Claude Code names after
  it.
- Drain the `SessionStart` hook's stdin before printing the briefing.
- Update deps:
  - Closing a terminal attached to an existing container no longer aborts the
    parent session.

## v0.17.0

- Update containerization-framework to v0.10.0.
- Boot the Containerization 0.53.0 init image.
- Also read `[container]` from `.config/compostbin.local.toml`. Each key it
  sets replaces the shared manifest's.

## v0.16.0

- Update containerization-framework to v0.9.0.
- Boot the Containerization 0.51.0 init image.

## v0.15.0

- Update containerization-framework to v0.6.0.
- Boot the Containerization 0.49.0 init image.

## v0.14.0

- Update containerization-framework to v0.4.0.
- Show progress on a terminal while `build` pulls its base or the init image.

### Breaking

- Relay `[host] ports` over vsock instead of a unix socket per port in the
  session directory. The guest half is in the image, so run `compostbin build`
  again before using ports.

## v0.13.0

- Update containerization-framework to v0.3.0.
- Pull in image/cache management that used to live in containerization.

## v0.12.0

- Update containerization framework to v0.2.2.
- Copy `~/.claude/agents` into every session, alongside `CLAUDE.md`,
  `settings.json` and `skills`.
- Read `~/.config/compostbin/config.toml`, which can merge `[claude] shared`
  entries to every session.

## v0.11.0

- Add `--profile <name>` to session commands, reading
  `~/.config/compostbin/profiles/<name>.toml` instead of the project's
  manifest. `compostbin install` creates that directory.
- Version the kernel and initfs in the compostbin cache; automatically
  detect updates.

## v0.10.0

- Add `compostbin install`, which installs or updates compostbin's Claude skills
  in `~/.claude/skills`.
  - `compostbin-manifest`
- Move manifest documentation from the README to `docs/manifest`.

## v0.9.1

- Extract `containerization-framework` to external repo; compostbin uses the
  published crate.
- Create the session's Claude home before the container mounts it. A host with
  no `~/.claude` and `seed_from_keychain = false` had nothing to create it, and
  the session failed to boot on a mount source that did not exist.

## v0.9.0

- Add `compostbin exec <command>`, which runs something other than Claude in the
  session, with `-t` for a terminal and `-U` / `--user <user>` for the guest
  user. `run` always attaches Claude, and `shell` is now `exec -t bash`.
- Attach every process to the caller's own stdin, stdout and stderr, instead of
  running it with no streams at all when the caller has no terminal. Piping a
  prompt in, or redirecting output to a file, now works, whether the command
  creates the container or joins one already running.
- Run `[container] setup` lines without the caller's stdin, which they could
  otherwise read before the attached process started.
- Host terminal resizes get passed through to guest processes.

## v0.8.1

- Specify a small, random container ID for the container builder.

## v0.8.0

- **Breaking:** build images with Containerization instead of `container build`
  and BuildKit. Removes last references to Apple's `container` CLI.
  - Requires rebuilding images!
- **Breaking:** remove `compostbin stop`, `compostbin port-relay` and
  `compostbin host-agent` -- these commands were all around controlling
  Apple's `container` CLI.
- Unpack each image once and clone it for every `compostbin run`, instead of
  unpacking it again on each run. Starting a session is near-instant after the
  first, and sessions on one image share disk blocks.
- Add `[container] setup`, shell lines run as `claude` in the project directory
  each time the container is created, before Claude starts.
- Add `-U` / `--user <user>` to `shell`. Defaults to the claude user.
- Fix `[container] env` not reaching Claude or `setup`.

## v0.7.0

- Also read `[[paths]]` from `.config/compostbin.local.toml`, which may be
  ignored from git. Adds `--local` option to `compostbin add`.

## v0.6.0

- Relay `[host] ports` through a unix socket per port instead of the vmnet
  gateway, so a forwarded port reaches the session's container and nothing else.
  Needs a `compostbin build`.
- Hold the port sockets in a relay that lives as long as the container rather
  than as long as the attached session, so a second `compostbin run` keeps its
  ports.
- Add a `host ports` check to `doctor`, which names a port nothing is listening
  on and a relay that has died.
- Fix a host channel that went silently dead: `clean` and the cleanup after
  Claude exits unlinked the spool directory the running container was mounting,
  so every later `shell` and `host-agent` for that container wrote to a
  directory the guest could no longer reach. Both now empty it in place.
- Install native claude into `/usr/local/bin/claude` and remove node from the
  base container.
- Remove build-essential from base docker file.

## v0.5.0

- Add `[host] clipboard` to send the guest's `pbcopy`, `xclip`, `xsel` and
  `wl-copy` to the macOS clipboard. Needs a `compostbin build`.

## v0.4.0

- Harden against container escapes.
- Add `deny` to `[host.commands.*]`, replacing the built-in cargo deny list
  (`--config`, `--manifest-path`, `-Z`). Nothing is denied by default.
- Avoid redundant symlink walks for nested workspace entries.
- Run `tty = true` host commands under a pty only when the caller's stdout is a
  terminal, so captured output has no escape codes.

## v0.3.0

- Add `[host] ports` to relay host ports into containers.

## v0.2.0

- Add `[image] run_as_root` for arbitrary privileged `RUN`
  commands added to the project docker image.

## v0.1.0

- Initial release.
