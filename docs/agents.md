# Agent Setup

The selected [profile](profiles.md) picks the agent layers in
[profiles.json](../chezmoi/.chezmoidata/profiles.json) (`agentLayers`). Each
apply resets drifted harness settings from the
[Claude settings modifier](../chezmoi/private_dot_claude/modify_private_settings.json)
and the [Codex configuration](../agents/codex/config.ts).

Keep Claude telemetry on. `DISABLE_TELEMETRY` also stops the feature-flag
fetch that auto mode, Remote Control, and cross-machine messaging need.

## Global Rules

Plugins ship the rules. Each harness reads them its own way:

| Harness        | Reads rules from                                                                                           |
| -------------- | ---------------------------------------------------------------------------------------------------------- |
| Claude Code    | `~/.claude/rules/` links that [claude-rules.ts](../agents/claude-rules.ts) creates                         |
| Grok Build CLI | The same links, through [its config modifier](../chezmoi/private_dot_grok/modify_private_config.toml)      |
| Grok Build app | The plugin's `.mdc` rules                                                                                  |
| Antigravity    | The plugin's `rules/*.md`                                                                                  |
| Codex          | `~/.codex/AGENTS.md`, rendered from [rules/shared.json](../agents/rules/shared.json) and `agents.start.md` |

Apply overwrites `~/.codex/AGENTS.md` and the managed settings. Put private
changes in these fragments instead:

| File                                      | Effect                                                                                  |
| ----------------------------------------- | --------------------------------------------------------------------------------------- |
| `~/.config/dotfiles/agents.start.md`      | Codex only: Markdown before the shared rules                                            |
| `~/.config/dotfiles/claude-automode.json` | Claude `autoMode`; without it, `autoMode` is kept                                       |
| `~/.config/dotfiles/claude-settings.json` | Deep-merged over the managed Claude settings                                            |
| `~/.config/dotfiles/codex.json`           | Codex key paths to values; each replaces the managed value                              |
| `~/.config/dotfiles/codex.rules`          | Renders to `~/.codex/rules/local.rules`                                                 |
| `~/.config/dotfiles/gatewai.json`         | Personal profiles: Claude Code gateway `baseUrl` and `keyCommand`, provisioned per host |

- The user must own each fragment and its symlink target, and nobody else may
  write to it.
- `keyCommand` runs without your shell's `PATH` or working directory.
- To keep fragments in a private checkout, run
  `./dotfiles apply PROFILE --agent-source DIR` once
  ([agent-source.ts](../agents/agent-source.ts)). Ship that checkout's skills
  and MCPs as a plugin listed in a [plugins/](../agents/plugins/) layer.
- When the rule fetch fails, apply needs a valid cache.
  `DOTFILES_AGENT_RULES_OFFLINE=1` uses the cache without fetching.

## Skill Sync

Edit the selected layer's manifest under [skills/](../agents/skills/),
[plugins/](../agents/plugins/), or [mcps/](../agents/mcps/), then sync:

```zsh
mise run agents:sync
mise run agents:update   # also refreshes every global skill, manual extras included
```

- Keep stack-specific skills in the consuming repository. The `slopskills`
  skill from the [workflow plugin](../agents/plugins/developer.json) installs
  them.
- Sync removes only what its locks under `~/.local/state/dotfiles/agents/`
  record, so manual installs survive.
- Put machine-specific skills, MCPs, and plugins in a gitignored
  `agents/local.json` ([local.ts](../agents/local.ts)). Keep credentials out
  of it.
- An MCP with `oauth.callbackPort` needs its callback registered with the
  provider: `http://localhost:PORT/callback` for Claude Code, and the
  `mcp_servers.NAME.oauth.callback_url` that sync writes to
  `~/.codex/config.toml` for Codex.
- An MCP `headersHelper` prints headers as JSON. Read the token from a
  mode-0600 file or a secret manager.
- Reload the Grok Build app window after a sync.
- In the Grok Build app, turn off Settings (`Cmd+Shift+J`) → Third-Party
  Imports → Include Third-Party Plugins, Skills, and Other Configs, or it
  loads Claude Code plugins beside its own copies. An unset value shows as off
  but acts as on: switch it on, then off.

## Agent Logins

Sign in once per machine: `codex login`, `grok login`, and `agy`. Over SSH,
use `codex login --device-auth` and `grok login --device-auth`. On macOS, run
`agy` from a GUI or Rex session: plain SSH cannot read its keychain login.

## MCP Authentication

Plugin-shipped MCPs sign in through each harness's MCP menu. For manifest
MCPs, `mise run agents:doctor` prints a repair command per row.

Over SSH, run the login under `ssh -t` and forward the printed loopback port
with `ssh -L PORT:127.0.0.1:PORT` before opening the URL locally.
