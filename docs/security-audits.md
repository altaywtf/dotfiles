# Security Audits

Audits report findings without applying fixes. After `./dotfiles prepare`,
run [host checks](../mise.toml) as the audited user:

```zsh
mise run audit workstation
mise run audit devbox --format json
```

Keep paths, reports and raw output private. Scanners can print secrets.
Review JSON summaries before sharing: devbox results include user names,
counts, rule IDs and severities.

## Findings

- [gitleaks-policy.json](../audit/secrets/gitleaks-policy.json) owns rule
  severity. Inspect `generic-api-key` findings before dismissing them; the
  detector often matches shell assignments.
- [.gitleaks.toml](../.gitleaks.toml) allowlists exact synthetic fixture values
  only: no real keys, whole paths, commits, or provider rules.
- A passing devbox audit does not prove privacy for every project descendant.

For a real secret:

1. Rotate or revoke it in the owning system.
2. Remove it from the repository and history when needed.
3. Record detector, affected surface, and rotation outcome without the value.

## Policy

Chezmoi manages `~/.config/dotfiles/audit.env`. To customize accepted GitHub
scopes and drift thresholds, point `AUDIT_POLICY_FILE` at a private copy of the
[policy template](../chezmoi/private_dot_config/private_dotfiles/private_audit.env)
and keep it free of credentials and identity-specific values.

## Deeper Host Checks

```zsh
./dotfiles audit host --allow-sudo-prompt
./dotfiles audit host --keep-artifacts DIR   # keep Lynis reports; they hold hostnames, paths, and network details
```

The optional mSCP check needs its baseline outside this repository. Replace
`26` with the host's macOS major version:

```zsh
mkdir -p ~/projects/security
cd ~/projects/security
git clone https://github.com/usnistgov/macos_security.git
cd macos_security
uv venv --python 3.13
uv pip install --python .venv/bin/python -r requirements.txt
PATH="$PWD/.venv/bin:$PATH" ./mscp.py --os_name macos --os_version 26 baseline -k 800-53r5_moderate
PATH="$PWD/.venv/bin:$PATH" ./mscp.py --os_name macos --os_version 26 guidance \
  custom/baselines/800-53r5_moderate_macos_26.0.yaml --script --no-docs
```

Back in the checkout, `./dotfiles audit repo` runs the repository scans
and invokes the compliance script only with `--check`. Pass
`--mscp-script PATH` for a custom location and `--allow-sudo-prompt` for
privileged checks. Review exceptions before any remediation.
