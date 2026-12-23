# Claude

``` toml
[claude]
shared = ["commands"]
```

- `shared` (`[]`): `~/.claude` entries copied from the host beyond `CLAUDE.md`,
  `agents`, `settings.json` and `skills`, which every session gets on every
  run. Each names a file or directory directly under `~/.claude`; links are
  followed, so the session gets their contents. The host copies are
  authoritative; edit them there.
- `home` (one per project): the host directory holding the session's
  `~/.claude`. Shared between projects, `--continue` resumes whichever ran last.

When the host sets `CLAUDE_CONFIG_DIR`, that directory stands in for
`~/.claude` here and for `compostbin install`, and the token comes from the
Keychain item Claude Code keeps for it.

## Global configuration

`~/.config/compostbin/config.toml` applies to every session, whichever manifest
or profile configures it. It takes only these keys:

``` toml
[claude]
keychain = true
shared   = ["commands"]

[container]
env = ["GITHUB_TOKEN"]

[container.environment]
EDITOR = "vi"

[host]
clipboard   = true
concurrency = 4
ports       = [7001]

[host.sockets.astaroth]
source = "~/.astaroth/mcp.sock"

[watchdog]
host_open_files_percent = 90

[workspace]
exclude = ["**/node_modules"]
```

- `keychain` (`false`): copies the Claude Code login between the host's login
  Keychain and the session, toward whichever holds an older login or none, so a
  session starts signed in, a login or refresh in the container reaches the
  host, and a refresh on the host reaches a running session. MCP tokens stay
  where they were made. Otherwise, set `ANTHROPIC_API_KEY` or log in
  interactively once; the login persists across sessions with the container's
  Claude home.
- `shared` (`[]`): merges into the project's `[claude] shared`.
- `env` (`[]`): merges into the project's `[container] env`, so every
  project's code can read these variables.
- `environment` (`{}`): the project's `[container.environment]` merges into
  it. A variable takes its value from the last of this file, the manifest and
  the local manifest to name it in `env` or `environment`.
- `clipboard` (`false`): turns on the project's `[host] clipboard`; see
  [Clipboard](host.md#clipboard). A manifest cannot turn it back off.
- `concurrency` (`8`): the default for the project's `[host] concurrency`.
- `ports` (`[]`): forwarded in every session, beside the project's
  `[host] ports`. See [Ports](host.md#ports).
- `sockets` (`{}`): relayed in every session, beside the project's
  `[host.sockets]`. See [Sockets](host.md#sockets). The session fails to start
  if a manifest redefines one, or puts another socket at its target.
- `host_open_files_percent` (`75`): the default for the project's
  `[watchdog] host_open_files_percent`. See
  [`[watchdog]`](container.md#watchdog).
- `exclude` (`[]`): prepended to the project's `[workspace] exclude`, which can
  re-include a path with a `!` pattern. See
  [Excluding paths](mounts.md#excluding-paths).

Anything `settings.json` refers to by path must be reachable in the guest: the
session's Claude home is `~/.claude` there too, but an absolute host path such
as `/Users/you/...` is not, and a script calling a host-only tool fails.
