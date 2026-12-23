# AGENTS.md

Public macOS and Ubuntu bootstrap framework.

## Where Code Goes

- Implementation, configuration, and unit tests live in their domain directory. Platform code goes under the domain's `darwin/` or `linux/`; create neither until needed. [lib/](lib/) holds only code several domains share.
- Policy and inventories live in code or config. Markdown links to them and covers manual steps and recovery.

## Work

- Identify the affected profile or repository-only tooling, then read its [task guide](README.md#guides).
- Keep repository-local instructions, secrets, and services with their consumer. Linux host packages and provisioning belong to the host.
- Pin binary-release tools in the [mise templates](chezmoi/.chezmoitemplates/mise.toml) and their OS siblings (enforced by [profiles.ts](verify/profiles.ts) and [runtime-pins.test.ts](verify/runtime-pins.test.ts)). [Homebrew](homebrew/) owns compiled packages, GUI apps, system services, and tools called by fixed privileged paths.
- Keep the repository standalone; it runs without a companion workspace manager.
- Document manual setup when automation would need opaque app-state edits or machine-specific credential juggling.
- Write automation in TypeScript/Effect. Bundle installed client adapters so they run without the checkout or its dependencies. Keep shell to the pre-Node launcher and small native exec shims such as sudo askpass and Git signing.
- Consult `node_modules/effect/AGENTS.md` when writing Effect code. Decode untrusted input with `Schema`.
- Keep Chezmoi templates in their native syntax.

## Boundaries

- Git holds no secrets, keys, certificates, local config, generated env files, or device keys. Identities and credential references come from the operator.
- Coding-agent auth, approvals, sessions, caches, worktrees, browser profiles, app state, and secret-manager sessions stay out of Git, summaries included.
- Keep service tokens out of shell startup, plists, supervisor configs, and tracked or generated env files. Follow [identity provisioning](docs/identities.md).
- Keep examples public-safe ([vendor-neutral.ts](verify/vendor-neutral.ts)). Private hosts, users, workspaces, repositories, and credential coordinates appear only in personal-layer agent sources that only personal profiles install.

## Verify and Deliver

- Follow [Contributing](CONTRIBUTING.md) for setup, checks, and delivery. Pick focused checks by domain from [checks.json](verify/checks.json); docs-only changes need no live profile checks or audits.
- For TypeScript edits, iterate with `pnpm exec vp test run --since-last-run`, then finish with `mise run verify:fast` or `mise run verify` (`--since-last-run` misses `.tmpl`, shell, and `fs`-read fixture edits).
- Run live checks only on the matching host and user.
- A push to `main` rolls out: machines with the [scheduled updater](docs/software-updates.md#dotfiles-convergence) fast-forward a clean checkout and apply their profile, without rollback.
- Use proper-case headings and sentence-case prose.

## Releases

- Git tags own release versions; keep `package.json` private and unversioned. [.releaserc.json](.releaserc.json) maps commit types to releases.
- PR CI does not run the release job. Prove release-tool compatibility before updating its pins; holds live in [renovate.json](renovate.json).
