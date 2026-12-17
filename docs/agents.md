# Agent Setup

The selected [profile](profiles.md) picks the agent layers in
[profiles.json](../chezmoi/.chezmoidata/profiles.json) (`agentLayers`).

Keep Claude telemetry on. `DISABLE_TELEMETRY` also stops the feature-flag
fetch that auto mode, Remote Control, and cross-machine messaging need.

## Global Rules

Each harness gets the `rules/*.md` of the plugins selected for it. Plugin sync
rewrites `~/.codex/AGENTS.md`; change rules in the plugin.

## OpenCode

Install OpenCode on a workstation or use the devbox CLI. `mise run agents:sync`
reads the selected plugins from Claude’s marketplace checkouts. Select both
`claude` and `opencode` for these plugins. Keep their `skills/`, `rules/*.md`
and HTTPS servers in `.mcp.json` at the plugin root.

On personal Macs, the [OpenCode LaunchAgent](../chezmoi/private_Library/LaunchAgents/local.dotfiles.opencode.plist.tmpl)
starts the shared service at graphical login. After a reboot, sign in to macOS
before connecting remotely. To start it before the next login, run
`opencode service start` on a devbox or open OpenCode on a workstation.

Sync sets `OPENCODE_DISABLE_CLAUDE_CODE_SKILLS=1` in the OpenCode service
environment. This skips automatic discovery in `.claude/skills` while keeping
`.agents/skills` and explicit plugin sources. When sync changes the flag,
restart the service after active sessions finish.

Both personal profiles disable OpenCode’s automatic Amazon Bedrock provider
so an inherited AWS profile does not add models to unrelated sessions.

On a personal workstation, install [Browse](https://opencode.ai/browse) at
`~/.local/bin/browse` before the first sync. Pair Chrome with `browse pair`.
Sync registers the local server when the binary is present.

The [adapter](../agents/opencode.ts) owns `~/.config/opencode/opencode.jsonc`
and `dotfiles-rules/`. Move hand edits out of the generated config before
syncing. Use `~/.config/opencode/AGENTS.md` for additional global instructions.
Call plugin skills by directory name without the marketplace prefix.
`mise run agents:doctor` checks generated files, the running local OpenCode
service, managed MCP connections and Browse when configured. It checks the
home directory, independent of the current project. Sign in through `/mcps`.

The doctor compares running OpenCode skills with managed `SKILL.md` files.
Run `/reload` in OpenCode if the catalog is stale, then check again.

The doctor also checks Claude and Codex login state. OpenCode reports enabled
chat models and matching stored connections. External credentials can work
without a stored connection. These checks do not send prompts.

Use `mise run agents:doctor -- --json` for automation. Inspect `findings` by
`harness` and `check`. Exit 1 means a failed check, a missing login or a
configuration error. Exit 2 means invalid arguments. An `unknown` status
counts toward `unverified` and does not fail the command. A connection does
not prove that a tool call or model inference works.

OpenCode reserves 600,000 tokens for [compaction](https://opencode.ai/docs/compaction/#buffer).
A 1M input window compacts at 400k. Windows of 600k or less use the default buffer.

Codex settings writes time out after two minutes. If a write times out, check
`~/.codex/config.toml` before retrying. The server may have saved the change.

## Local Settings

Apply overwrites the managed
[Claude](../chezmoi/private_dot_claude/modify_private_settings.json) and
[Codex](../agents/codex/config.ts) settings. Put private changes in these
fragments instead:

| File                                      | Effect                                                                                                                                                                         |
| ----------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `~/.config/dotfiles/claude-automode.json` | Claude `autoMode`; without it, `autoMode` is kept                                                                                                                              |
| `~/.config/dotfiles/claude-settings.json` | Deep-merged over the managed Claude settings                                                                                                                                   |
| `~/.config/dotfiles/codex.json`           | Codex key paths to values; each replaces the managed value                                                                                                                     |
| `~/.config/dotfiles/opencode.json`        | Personal profiles: `claudeConfigDirs` lists [Claude login folders](https://opencode.ai/docs/claude-agent#rotate-between-accounts) in order. Sign in separately in each folder. |
| `~/.config/dotfiles/codex.rules`          | Renders to `~/.codex/rules/local.rules`                                                                                                                                        |
| `~/.config/dotfiles/gatewai.json`         | Personal profiles: Claude Code gateway `baseUrl` and `keyCommand`, provisioned per host                                                                                        |

- The user must own each fragment and its symlink target, and nobody else may
  write to it.
- `keyCommand` runs without your shell's `PATH` or working directory.
- To keep fragments in a private checkout, run
  `./dotfiles apply PROFILE --agent-source DIR` once
  ([agent-source.ts](../agents/agent-source.ts)). Ship that checkout's skills
  and MCPs as a plugin listed in a [plugins/](../agents/plugins/) layer.

## Skill Sync

On `personal-workstation` and `personal-devbox`, launch Paper Desktop once to
install `~/.paper/bin/paper`. The [stdio relay](https://paper.design/docs/mcp)
lists tools with Desktop closed. Open a file on the agent’s Mac to read or edit it.

Edit the selected layer's manifest under [skills/](../agents/skills/),
[plugins/](../agents/plugins/), or [mcps/](../agents/mcps/), then sync:

```zsh
mise run agents:sync
mise run agents:update   # also refreshes every global skill, manual extras included
```

- Keep stack-specific skills in the consuming repository. The `slopskills`
  skill from the [workflow plugin](../agents/plugins/developer.json) installs
  them.
- Put machine-specific skills, MCPs, and plugins in a gitignored
  `agents/local.json` ([local.ts](../agents/local.ts)). Keep credentials out
  of it.
- An MCP with `oauth.callbackPort` needs its callback registered with the
  provider: `http://localhost:PORT/callback` for Claude Code, and the
  `mcp_servers.NAME.oauth.callback_url` that sync writes to
  `~/.codex/config.toml` for Codex.
- An MCP `headersHelper` prints headers as JSON. Read the token from a
  mode-0600 file or a secret manager.

## Agent Logins

Sign in once per machine with `codex login` and `agy`. Over SSH,
use `codex login --device-auth`. On macOS, run
`agy` from a GUI or Rex session: plain SSH cannot read its keychain login.

## MCP Authentication

Plugin-shipped MCPs sign in through each harness's MCP menu. For manifest
MCPs, `mise run agents:doctor` prints a repair command per row.

Over SSH, run the login under `ssh -t` and forward the printed loopback port
with `ssh -L PORT:127.0.0.1:PORT` before opening the URL locally.
