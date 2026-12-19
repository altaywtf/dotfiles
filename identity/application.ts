import { Schema } from "effect";
import { spawnSync } from "node:child_process";
import { lstatSync, readFileSync, realpathSync } from "node:fs";
import { join, dirname } from "node:path";
import { writeFileAtomic } from "../lib/atomic-write.ts";

const slug = Schema.String.check(Schema.isPattern(/^[a-zA-Z0-9][a-zA-Z0-9-]*$/));
const id = Schema.Int.check(Schema.isGreaterThan(0));

export const Application = Schema.Struct({
  principal: Schema.Struct({
    kind: Schema.Literal("application"),
    name: slug,
    email: Schema.String.check(
      Schema.isPattern(/^\d+\+[a-zA-Z0-9-]+\[bot\]@users\.noreply\.github\.com$/),
    ),
  }),
  github: Schema.Struct({
    provider: Schema.Literal("gh-app-auth"),
    app_id: id,
    installations: Schema.NonEmptyArray(
      Schema.Struct({
        account: slug,
        id,
        patterns: Schema.NonEmptyArray(
          Schema.String.check(
            Schema.isPattern(/^github\.com\/[a-zA-Z0-9-]+\/(?:\*|[a-zA-Z0-9_.-]+)$/),
          ),
        ),
      }),
    ),
  }),
  git: Schema.Struct({ transport: Schema.Literal("https"), signing: Schema.Literal("github-api") }),
});

function requireApp(condition: unknown, message: string): asserts condition {
  if (!condition) {
    const error = new Error(message);
    error.name = "IdentityProblem";
    throw error;
  }
}

function present(path: string, privateFile = true) {
  const info = lstatSync(path, { throwIfNoEntry: false });

  if (!info) {
    return false;
  }

  requireApp(
    info.isFile() &&
      info.uid === process.getuid?.() &&
      !(info.mode & (privateFile ? 0o077 : 0o022)) &&
      realpathSync(dirname(path)) ===
        join(
          realpathSync(process.env.HOME || ""),
          dirname(path).slice((process.env.HOME || "").length),
        ),
    "Unsafe GitHub App file",
  );

  return true;
}

function normalized(text: string) {
  return text
    .split("\n")
    .filter((line) => line && !line.startsWith("#"))
    .join("\n");
}

export function applicationIdentity(
  home: string,
  data: typeof Application.Type,
  action: string,
  completed: Array<string>,
) {
  const { principal, github } = data;
  const bot = `${principal.name}[bot]`;
  const dir = join(home, ".config/gh/extensions/gh-app-auth");
  const key = join(dir, "keys", `${principal.name}.pem`);
  const helper = join(home, ".local/share/gh/extensions/gh-app-auth/gh-app-auth");
  requireApp(
    /^\/[a-zA-Z0-9_./-]+$/.test(home) &&
      principal.email.endsWith(`+${bot}@users.noreply.github.com`),
    "Check the service home and bot email",
  );
  requireApp(
    !process.env.GH_TOKEN &&
      !process.env.GITHUB_TOKEN &&
      !process.env.GIT_CONFIG_GLOBAL &&
      !process.env.GH_CONFIG_DIR &&
      (!process.env.XDG_CONFIG_HOME || process.env.XDG_CONFIG_HOME === join(home, ".config")),
    "Remove inherited GitHub credentials and configuration overrides",
  );
  requireApp(present(key) && present(helper, false), "Provision the App PEM and gh-app-auth first");
  const accounts = new Set<string>();

  const entries = github.installations.map((installation) => {
    const account = installation.account.toLowerCase();
    requireApp(
      !accounts.has(account) &&
        installation.patterns.every(
          (pattern) =>
            pattern.startsWith(`github.com/${installation.account}/`) &&
            !pattern.endsWith("/.") &&
            !pattern.endsWith("/.."),
        ),
      "Check GitHub App installation scopes",
    );
    accounts.add(account);

    return `    - name: ${principal.name}-${installation.account}
      app_id: ${github.app_id}
      installation_id: ${installation.id}
      private_key_path: ${key}
      private_key_source: filesystem
      patterns:
${installation.patterns.map((pattern) => `        - ${pattern}`).join("\n")}
      priority: 5`;
  });

  const files = [
    [
      "github.app",
      join(dir, "config.yml"),
      `version: "1.0"
github_apps:
${entries.join("\n")}
`,
    ],
    [
      "git.helper",
      join(home, ".config/git/github-app.gitconfig"),
      `[credential "https://github.com"]
\thelper =
\thelper = !${helper} git-credential
\tuseHttpPath = true
`,
    ],
    [
      "git.author",
      join(home, ".gitconfig"),
      `[core]
\tignorecase = false
[user]
\tname = ${bot}
\temail = ${principal.email}
[commit]
\tgpgsign = false
[tag]
\tgpgsign = false
[include]
\tpath = ~/.config/git/github-app.gitconfig
`,
    ],
  ];

  const planned: Array<string> = [];

  for (const [label, path, text] of files) {
    if (present(path)) {
      requireApp(
        normalized(readFileSync(path, "utf8")) === normalized(text),
        `Conflicting ${label}; review existing service configuration`,
      );
      continue;
    }

    if (action === "apply") {
      writeFileAtomic(path, text);
      completed.push(label);
    } else {
      planned.push(label);
    }
  }

  if (!planned.length) {
    requireApp(
      spawnSync(helper, ["list", "--verify-keys"], { cwd: home, stdio: "ignore", timeout: 15_000 })
        .status === 0,
      "gh-app-auth could not verify the key",
    );
  } else if (action === "doctor") {
    process.exitCode = 1;
  }

  return {
    status: planned.length ? "changes_required" : "ready",
    principal,
    planned,
    completed,
    pending: [],
  };
}
