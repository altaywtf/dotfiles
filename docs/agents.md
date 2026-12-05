# Agent Setup

The selected [profile](profiles.md) controls global rules, skills, plugins,
and MCPs. Setup replaces drifted harness defaults on each run; the
[Claude settings modifier](../chezmoi/private_dot_claude/modify_private_settings.json)
and [Codex configuration](../agents/codex/config.ts) own them.

Keep Claude telemetry on: `DISABLE_TELEMETRY` also stops the feature-flag
fetch that auto mode, Remote Control, and cross-machine messaging need.

## Global Rules

[rules/shared.json](../agents/rules/shared.json) lists the shared rule sources; apply drops
leading YAML frontmatter, and the text must then start with a `##` heading. Apply renders `~/.codex/AGENTS.md` for Codex,
which can't load plugin rules. The other harnesses load rules from the installed plugins:

| Harness        | Rules                                                                                |
| -------------- | ------------------------------------------------------------------------------------ |
| Claude Code    | Plugin sync links each plugin's `rules/*.md` to `~/.claude/rules/<plugin>-<rule>.md` |
| Grok Build CLI | The same links, through `compat.claude.rules`                                        |
| Grok Build app | The plugin's `.mdc` rules                                                            |
| Antigravity    | The plugin's `rules/*.md`, which set `trigger: always_on`                            |

[claude-rules.ts](../agents/claude-rules.ts) removes only links into Claude's marketplace checkouts and
refuses to replace your own rule files. Apply removes the retired `~/.claude/CLAUDE.md`,
`~/.gemini/GEMINI.md`, and `~/.grok/AGENTS.md` links and the old `~/.agents/AGENTS.md`, which Antigravity
read as a workspace rule from `~`, and keeps files of your own at the link paths.
Apply replaces the composed file without backup, so keep private edits in fragments:

| File                                      | Effect                                                                                                                                                           |
| ----------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `~/.config/dotfiles/agents.start.md`      | Markdown before the shared rules                                                                                                                                 |
| `~/.config/dotfiles/claude-automode.json` | Claude `autoMode`; without it, `autoMode` is kept                                                                                                                |
| `~/.config/dotfiles/claude-settings.json` | Deep-merged over the managed Claude settings                                                                                                                     |
| `~/.config/dotfiles/codex.json`           | Codex key paths to values; each replaces the managed value                                                                                                       |
| `~/.config/dotfiles/codex.rules`          | Renders to `~/.codex/rules/local.rules`                                                                                                                          |
| `~/.config/dotfiles/gatewai.json`         | Personal workstations and devboxes: Claude Code uses the `baseUrl` gateway with the `keyCommand` key. `keyCommand` runs without your shell's `PATH` or directory |

- Each fragment, or its symlink target, must be owned by the user and
  writable by nobody else.
- To keep fragments in a private directory, run
  `./dotfiles apply PROFILE --agent-source DIR` once. [agent-source.ts](../agents/agent-source.ts)
  links `agents.start.md` from `rules/altay.md` and the `DIR/settings/` fragments;
  `gatewai.json` is provisioned per host outside `--agent-source`.
- An agent source provides only `rules/` and `settings/`. Ship its skills and
  MCPs as a plugin, and list that plugin in a [plugins/](../agents/plugins/)
  layer.
- Setup needs a valid rule cache when fetching fails.
  `DOTFILES_AGENT_RULES_OFFLINE=1` uses the cache without fetching.

## Skill Sync

Keep stack-specific skills in the consuming repository; the `slopskills` skill
from the [workflow plugin](../agents/plugins/developer.json) installs them.
[profiles.json](../chezmoi/.chezmoidata/profiles.json) selects `agentLayers`;
edit the selected layer's manifest under [skills/](../agents/skills/),
[plugins/](../agents/plugins/), or [mcps/](../agents/mcps/).

```zsh
mise run agents:sync
mise run agents:update   # also refreshes every global skill, manual extras included
```

- Third-party manifest skills pin a commit
  (`https://github.com/OWNER/REPO/tree/SHA`); Renovate proposes new ones.
- Sync removes only entries its locks under `~/.local/state/dotfiles/agents/`
  record, so manual installs survive.
- Machine-specific skills, MCPs, and plugins go in an optional,
  gitignored `agents/local.json` with `skills`, `mcps`, and `plugins` arrays
  in the manifest entry shapes. Entries only add; keep credentials out of it.
- A remote MCP that needs a bearer token sets `headersHelper` to an absolute
  or `~/` path and `harnesses` to `["claude"]`; Codex has no equivalent. The
  helper prints the headers as JSON and reads the token from a mode-0600 file
  or a secret manager.
- A remote MCP whose OAuth provider refuses dynamic client registration sets
  `oauth` to `{ "clientId": "…", "callbackPort": 8080 }`. Register
  `http://localhost:PORT/callback` for Claude Code and the
  `mcp_servers.NAME.oauth.callback_url` that sync writes to
  `~/.codex/config.toml` for Codex. `oauth` and `headersHelper` are mutually
  exclusive.
- A plugin `marketplace` is `owner/repo`, an HTTPS or SSH Git URL, or an
  absolute path. Sources other than `owner/repo` need a `marketplaceId`.
- When `agy` is installed, plugin sync installs Claude-layer plugins into
  `~/.gemini/config/plugins/`.
- When `project-roots` is on, sync trusts `~/projects`, `~/.worktrees`, and
  `~/.codex/worktrees` for Antigravity, and the checkouts under `~/projects`,
  `~/.worktrees`, and `$CODEX_HOME/worktrees` for Codex. An unset `CODEX_HOME`
  uses `~/.codex/worktrees`. It only adds Antigravity entries. Every profile
  turns this on.
- The `grok-build` plugin harness covers the Grok Build CLI (`grok`) and app
  (`grok-build`). Sync runs `grok plugin install --trust` for the CLI and copies
  each plugin into `~/.cursor/plugins/local/<name>` for the app. It skips a
  plugin the app installed from a marketplace, which cloud agents also use.
  Reload the app window to pick up changes.
- For a plugin the app installed from a marketplace, sync also runs
  `grok mcp disable` on its MCP servers: the CLI uses the app's hosted
  connectors instead.
- [Grok Build CLI's config modifier](../chezmoi/private_dot_grok/modify_private_config.toml)
  turns off its Claude Code imports.
- In the Grok Build app, turn off Settings (`Cmd+Shift+J`) → Third-Party
  Imports → Include Third-Party Plugins, Skills, and Other Configs. Otherwise
  it loads Claude Code plugins beside its own copies. An unset value shows as
  off but acts as on: switch it on, then off.
- On the workstation profile, `grok-build.sync-local-skills` copies manifest
  and plugin skills into the Grok Build app's user store as real files, then
  asks the running app to upload those paths. A skill is published when that
  store's index row is live and pushed. The next Cloud Agent mounts it at
  `/cursor/stores/user/skills/<name>`. The Application Support checkout is the
  mirror, not the upload source. Sync leaves a skill in place when its lock
  file does not own it, and fails if the switch is on and the app is absent.
  Other profiles leave the store alone.
- The Grok Build app has no global rules file. Personal rules load from the
  installed plugin's `rules/altay.mdc`. Shared rules load from the ffss plugin.
  `agents.start.md` feeds only Codex, through `~/.codex/AGENTS.md`.

## Agent Logins

Sign in once per machine: `codex login`, `grok login` and `agy`. Grok 2.x
keeps its own login; a 1.x login does not carry over. Over SSH, use
`codex login --device-auth` and `grok login --device-auth`. On macOS, run
`agy` from a GUI or Rex session: plain SSH cannot read its keychain login.

## MCP Authentication

Plugin-shipped MCPs sign in through each harness's MCP menu. For manifest
MCPs, `mise run agents:doctor` prints a repair command per row.

Over SSH, run the login under `ssh -t` and forward the printed loopback port
with `ssh -L PORT:127.0.0.1:PORT` before opening the URL locally.
