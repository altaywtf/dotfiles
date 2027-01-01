# Agent Setup

The [catalog loader](../bootstrap/native/src/transaction/catalog.rs) selects profile layers from
[the agent catalog](../agents/layers.json).

Dotfiles sets `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1` to disable Claude Code
telemetry, feedback, error reports and automatic updates. Mise manages CLI updates.
This also disables [feature-flag fetching](https://code.claude.com/docs/en/env-vars#features-that-need-feature-flag-fetching),
so Remote Control and cross-machine messaging are unavailable.

Claude Code skips the prompt attribution header, built-in Git instructions,
initial Git status and automatic registration of the official marketplace.
Some auto mode classifier requests can still include the header.

Codex shells inherit the platform’s `core` environment, including `HOME` and
`PATH` on Unix. Shell startup files can still load additional variables.
Pass credentials only to the command that needs them.

## Global Rules

Each harness gets the `rules/*.md` of the plugins selected for it. Plugin sync
updates `~/.codex/AGENTS.md`; change rules in the plugin. Before updates,
sync can verify existing files and links against the installed plugins.
If sync keeps an edited or unverified rule, inspect the reported path.
Move it outside the rules directory and run `mise run agents:sync`.
Compare your copy with the regenerated rule before restoring local edits.
Rules outside the current selection will not regenerate.

## OpenCode

Select `opencode` in a plugin's `harnesses` to use it without a Claude or
Codex installation. Add the other clients when they need the same plugin.
The first `mise run agents:sync` clones each selected Git source into
`~/.local/share/agent-plugins/<marketplaceId>` using your Git configuration.
Private sources need noninteractive Git access. An absolute local source
is read in place. Existing Claude and Codex checkouts stay where they are.

OpenCode sync reads [Agent Plugins](https://agent-plugins.org/specification)
1.0.0 packages with a root `plugin.json` matching the catalog name. It
imports `skills/` and HTTPS `streamable-http` servers from `mcp.json`
with just a type and URL. It also loads `rules/*.md` as instructions.
It doesn't run hooks. For repositories without a root `plugin.json`,
sync resolves the named local plugin in `.claude-plugin/marketplace.json`
and accepts legacy `.mcp.json` servers.

Repeat syncs and checks use the existing OpenCode checkout offline.
`mise run agents:update` fetches and fast-forwards clean checkouts.
If the origin, branch or local files have changed, inspect the checkout
before retrying. Removing a catalog entry leaves its checkout on disk.

After rebooting a personal Mac, sign in to start the
[shared service](../chezmoi/private_Library/LaunchAgents/local.dotfiles.opencode.plist.tmpl)
before connecting remotely. For a manual start on a workstation, open OpenCode.

On macOS devboxes, keep the global mise link for OpenCode available at login.
The login agent launches the CLI directly because macOS can reject the mise
shim during startup. The devbox label gives the signed CLI its own macOS
background item. Log out and back in after upgrading from the shim.

Managed Linux devboxes omit the [user unit](../chezmoi/private_dot_config/systemd/user/dotfiles-opencode.service).
Run `opencode service start` there.

On Linux devboxes with the user unit, enable startup once after applying the profile:

```sh
sudo loginctl enable-linger "$(id -un)"
systemctl --user daemon-reload
systemctl --user enable --now dotfiles-opencode.service
```

For a manual start with the unit, run `systemctl --user start dotfiles-opencode.service`.
For a planned restart, wait for sessions and terminal jobs to finish, then run
`systemctl --user restart dotfiles-opencode.service`. Starting from the CLI
can leave the server outside systemd.

The unit signals only the server so OpenCode can hand persistent terminals to
a replacement server. A stopped unit can still have child processes. Check
`systemctl --user status dotfiles-opencode.service` before maintenance.

`enable --now` returns while OpenCode starts. Check `opencode service status`
for the server URL. If it still reports stopped after startup, inspect
`journalctl --user -u dotfiles-opencode.service -b`.

Use `AGENTS.md` for project instructions and `.agents/skills` or a plugin for
shared skills. The managed OpenCode service skips `CLAUDE.md` and `.claude/skills`.
The service reads these environment settings at startup. Restart it when idle
after changing them. The Claude Agent provider keeps its own account settings.
If sync reports a change to service settings, restart the service when idle.

On a macOS devbox, restart it through launchd. A service started over SSH may
not reach Claude logins in the login keychain:

```zsh
opencode service stop
launchctl kickstart "gui/$(id -u)/local.dotfiles.opencode.devbox"
```

Personal profiles load the [Broski](https://github.com/altaywtf/broski/blob/main/docs/opencode.md#messages-from-your-conversations)
plugin, so their conversations can message the assistant. OpenCode installs new
releases itself. On the assistant's own machine, `broski setup` installs the full plugin, and
`broskiDevices` in the [local settings](#local-settings) names the other devices it connects to.

Workstation setup installs [Browse](https://opencode.ai/browse) at
`~/.local/bin/browse` and registers it in OpenCode; Browse updates itself.
[Configure Helium](bootstrap.md#workstation-options) to add its extension, then
pair Helium with `browse pair`.

The [adapter](../bootstrap/native/src/clients/opencode.rs) owns `~/.config/opencode/opencode.jsonc`.
Move hand edits out of the generated config before
syncing. Use `~/.config/opencode/AGENTS.md` for additional global instructions.
Call plugin skills by directory name without the marketplace prefix.
Sign in to MCP servers through `/mcps`. If the skill catalog is stale, run `/reload`.

## Grok Build

Both workstation profiles use the `grok` harness for the CLI and editor.
Select it explicitly in a plugin's `harnesses`. Sync reads the same Agent
Plugins checkouts as OpenCode. Either client can use them on its own.

- The CLI loads links in `~/.grok/plugins/`. Sync adds names to `[plugins].enabled`
  and directories to `[paths].extra_rule_dirs` in `~/.grok/config.toml`.
  For plugins that supply only `mcp.json`, sync prepares a CLI copy with
  `.mcp.json` under `~/.local/share/dotfiles/grok/`.
- The editor [rejects links outside its local folder](https://docs.grok.com/build/agents-window/plugins#test-plugins-locally).
  Sync copies the manifest, skills and MCP file into `~/.cursor/plugins/local/`
  and converts Markdown rules to always-on `.mdc` files. Reload the editor
  after updating plugins. Enable local plugin imports if your organization
  restricts them.

Use trusted sources. Enabling a CLI plugin can activate its hooks and servers.
Start a fresh CLI session after `mise run agents:update`. Run `grok inspect`
to check paths and `./dotfiles agents check` to check managed files.
Sync leaves unrelated entries alone. If it reports a conflict, move your
edited plugin aside or reconcile the named config entry before retrying.

Workstation sync defaults Claude, Cursor and Codex imports to off in the
CLI. Explicit `[compat.<vendor>]` choices in `~/.grok/config.toml` survive
sync. Check `grok inspect --json | jq '.externalCompat.cells'` for overrides.
The CLI still recognizes top-level `CLAUDE.md` and applies permission
policies separately. Keep shared instructions in `AGENTS.md`.

If you used Paper through Claude, register it directly with
`grok mcp add --scope user paper "$HOME/.paper/bin/paper" -- mcp`.

In the editor, turn off **Settings → Agents → Third-Party Imports →
Include Third-Party Plugins, Skills, and Other Configs** and reload.
Leave **Import Claude Code Conversations** off if shown. These switches
live in app state and are independent of the CLI settings.

### Recover an Interrupted Grok Sync

Run `mise run agents:sync` again. If the CLI settings match either the
previous or the pending plugin selection, sync repairs the links and
preserves unrelated settings.

An interruption can also leave a `.tmp*` folder in `~/.cursor/plugins/` or
`~/.local/share/dotfiles/`. It holds only copies that sync made. Delete it
after a successful sync. If sync still reports a kept editor plugin, the copy
was edited or its source changed after the interruption. Move the reported
folder aside and sync again.

If sync reports edited entries, back up `~/.grok/config.toml`. Look in
`~/.local/state/dotfiles/agents/` without changing the receipts:

- For an ordinary edit, restore the selection in `grok.json`.
- If `grok.pending.json` exists, you can also restore its `next` selection.
  On first install, a missing `grok.json` means the previous selection was empty.

Use one selection for both arrays. Include each plugin name once in
`[plugins].enabled` and each non-null `rules` path once in
`[paths].extra_rule_dirs`. Remove managed entries outside that selection
and leave unrelated entries alone. Run `mise run agents:sync`, then
`./dotfiles agents check`.

## Agent Checks

`mise run agents:doctor` checks the [local setup](../bootstrap/native/src/doctor.rs)
from the home directory. It sends no prompts. Over SSH on macOS, a signed-out
result for any Claude account shows as `unknown` because the login keychain
may be unavailable. Run the check locally on the Mac to confirm.
External credentials can work without a stored connection.

Use `mise run agents:doctor -- --json` for automation. Inspect `findings` by
`harness` and `check`. Exit 1 means a failed check, a missing login or a
configuration error. Exit 2 means invalid arguments. An `unknown` status
counts toward `unverified` and does not fail the command. A connection does
not prove that a tool call or model inference works.

Codex settings writes time out after two minutes. If a write times out, check
`~/.codex/config.toml` before retrying. The server may have saved the change.

## Local Settings

Keep private settings outside the generated files:

| File                                      | Effect                                                                                                                                                                        |
| ----------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `~/.config/dotfiles/claude-settings.json` | Deep-merged over the managed Claude settings                                                                                                                                  |
| `~/.config/dotfiles/codex.json`           | Codex key paths to values; each replaces the managed value                                                                                                                    |
| `~/.config/dotfiles/opencode.json`        | Personal profiles: `claudeConfigDirs` sets the Claude account rotation order. On the assistant's machine, `broskiDevices` maps each device's HTTPS origin to its fnox profile |

- [Sign in to each Claude account](https://opencode.ai/docs/claude-agent#rotate-between-accounts)
  on each host. Leave `CLAUDE_CONFIG_DIR` unset for the default login.
- The user must own each fragment and its symlink target, and nobody else may
  write to it.
- `keyCommand` runs without your shell's `PATH` or working directory.
- To keep fragments in a private checkout, run
  `./dotfiles apply PROFILE --agent-source DIR` once
  ([fragments.rs](../bootstrap/native/src/transaction/fragments.rs)). Ship that checkout's skills
  and MCPs as a plugin in the [personal layer](../agents/layers.json).

## Marketplace Renames

A client can remember the old marketplace ID for a repository even after
you uninstall its plugin. Sync owns individual plugins. Removing a whole
marketplace can erase other plugins, settings and saved data.

1. Check `claude plugin marketplace list` and `claude plugin list`, or
   `codex plugin marketplace list` and `codex plugin list`. Compare the old
   ID and source with the new entry in [the catalog](../agents/layers.json).
2. Only if the old ID belongs to that source and no unrelated installs use
   it, remove the retired registration with `claude plugin marketplace remove OLD_ID`
   or `codex plugin marketplace remove OLD_ID`. Stop if ownership is unclear.
3. Run `mise run agents:sync` from the current checkout. Confirm the new ID
   and rule paths, then sync again to check that unrelated installs remain.
   Run `opencode reload` and `mise run agents:doctor` to verify the live catalog.

## Plugin and MCP Sync

On personal profiles, launch Paper Desktop once to install
`~/.paper/bin/paper`, then sync. The [stdio relay](https://paper.design/docs/mcp)
lists tools with Desktop closed. Open a file on the agent’s Mac to read or edit it.

Edit the selected layer in [layers.json](../agents/layers.json). Keep all
layers, even empty ones (`{}`). Each can list `plugins` and `mcps`.
Sync validates both categories in every tracked layer first. An invalid
entry stops it even when the profile skips that layer. Then sync applies
the selected layers in order and reads the matching local category last:

```zsh
mise run agents:sync
mise run agents:update   # also updates plugins
```

Both run [agent sync](../bootstrap/native/src/transaction/sync.rs).
The [client adapters](../bootstrap/native/src/clients/) run each harness's commands.
If one harness fails, sync still tries the others. Claude Code and Codex keep
plugins you dropped from the selection until a later sync succeeds. A failed
sync also stops `./dotfiles apply` before it renders the final Claude settings.
After a failed sync, fix the error and rerun `mise run agents:sync` with the
desired selection. [Recovery](../bootstrap/native/src/ownership/ledger.rs) can remove new installs
that you dropped from the selection. Check each `Unconfirmed install` warning
in the named client. Remove the item manually only if you know it is unwanted.

- Ship global skills in a plugin. Keep stack-specific skills in the consuming repository.
- Put machine-specific MCPs and plugins in a gitignored
  [`agents/local.json`](../bootstrap/native/src/transaction/catalog.rs). Keep credentials out
  of it. Omit a category to preserve its local ownership. Set it to `[]`
  to retire this checkout's entries for that category. Removing the file
  retires this checkout's entries for all categories.
- An MCP with `oauth.callbackPort` needs its callback registered with the
  provider: `http://localhost:PORT/callback` for Claude Code, and the
  `mcp_servers.NAME.oauth.callback_url` that sync writes to
  `~/.codex/config.toml` for Codex.
- An MCP `headersHelper` prints headers as JSON. Read the token from a
  mode-0600 file or a secret manager.

## Agent Logins

Sign in once per machine with `codex login`. Over SSH, use `codex login --device-auth`.

## MCP Authentication

Plugin-shipped MCPs sign in through each harness's MCP menu. For manifest
MCPs, `mise run agents:doctor` prints a repair command per row.

Over SSH, run the login under `ssh -t` and forward the printed loopback port
with `ssh -L PORT:127.0.0.1:PORT` before opening the URL locally.
