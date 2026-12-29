# AGENTS.md

Public macOS and Ubuntu bootstrap framework.

## Where Code Goes

- Implementation, configuration, and unit tests live in their domain directory. Platform code goes under the domain's `darwin/` or `linux/`; create neither until needed. [lib/](lib/) holds only code several domains share.
- Policy and inventories live in code or config. Markdown links to them and covers manual steps and recovery.

## Work

- Identify the affected profile or repository-only tooling, then read its [task guide](README.md#guides).
- Keep repository-local instructions, secrets, and services with their consumer. Linux host packages and provisioning belong to the host.
- Pin binary-release tools in the [mise templates](chezmoi/.chezmoitemplates/mise.toml) and their OS siblings (enforced by [repository_homes.rs](bootstrap/native/tests/repository_homes.rs) and [repository_checks.rs](bootstrap/native/tests/repository_checks.rs)). [Homebrew](homebrew/) owns compiled packages, GUI apps, system services, and tools called by fixed privileged paths.
- Keep the repository standalone; it runs without a companion workspace manager.
- Document manual setup when automation would need opaque app-state edits or machine-specific credential juggling.
- Prefer declarative mise configuration for tools, repositories and task dependencies. Use Rust for the [bootstrap CLI](bootstrap/native/), other automation, development tooling and tests. Validate untrusted input at each boundary.
- Keep installed client adapters runnable without the checkout or its dependencies. Keep shell to the launcher and small native exec shims such as sudo askpass and Git signing.
- Retire TypeScript as replacement tests cover the supported behavior. Profiles may still install Node for applications. When maintaining existing Effect code, consult `node_modules/effect/AGENTS.md` and decode untrusted input with `Schema`.
- Keep Chezmoi templates in their native syntax.

## Boundaries

- Git holds no secrets, keys, certificates, local config, generated env files, or device keys. Identities and credential references come from the operator.
- Coding-agent auth, approvals, sessions, caches, worktrees, browser profiles, app state, and secret-manager sessions stay out of Git, summaries included.
- Keep service tokens out of shell startup, plists, supervisor configs, and tracked or generated env files. Follow [identity provisioning](docs/identities.md).
- Keep examples public-safe ([vendor-neutral.ts](verify/vendor-neutral.ts)). Private hosts, users, workspaces, repositories, and credential coordinates appear only in personal-layer agent sources that only personal profiles install.

## Verify and Deliver

- Follow [Contributing](CONTRIBUTING.md) for setup, checks, and delivery. Focus with `pnpm exec vp test <path>` or one `check:*` task from [mise.toml](mise.toml); docs-only changes need no live profile checks or audits.
- For TypeScript edits, iterate with `pnpm exec vp test run --since-last-run`, then finish with `mise run verify:fast` or `mise run verify` (`--since-last-run` misses `.tmpl`, shell, and `fs`-read fixture edits).
- For changes to what a profile installs or what `./dotfiles check` reports, use [verify-dotfiles](.agents/skills/verify-dotfiles/SKILL.md).
- Run live checks only on the matching host and user.
- A push to `main` rolls out once CI passes: it moves the `verified` branch, and machines with the [scheduled updater](docs/software-updates.md#dotfiles-convergence) fast-forward a clean checkout to it and apply their profile, without rollback.
- Use proper-case headings and sentence-case prose.
