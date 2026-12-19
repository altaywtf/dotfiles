import { Schema } from "effect";
import { spawnSync } from "node:child_process";
import {
  existsSync,
  linkSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { dirname, join, resolve } from "node:path";
import { parseArgs, types } from "node:util";
import { parse, stringify } from "smol-toml";
import { ageIdentityPath } from "./age.ts";
import { githubSshConfig } from "./github-ssh.ts";
import { Application, applicationIdentity } from "./application.ts";

const Key = Schema.String.check(Schema.isPattern(/^~\/\.ssh\/[a-zA-Z0-9][a-zA-Z0-9_.-]*$/));

const Manifest = Schema.Struct({
  principal: Schema.Struct({
    name: Schema.String.check(Schema.isPattern(/^[^\r\n<>]+$/)),
    email: Schema.String.check(Schema.isPattern(/^[\w.+-]+@[\w.-]+$/)),
  }),
  ssh: Schema.optionalKey(Schema.Struct({ authentication: Key, signing: Key })),
});

const Pins = Schema.Struct({
  authentication: Schema.String,
  signing: Schema.String,
  age: Schema.String,
  pending: Schema.Array(
    Schema.Literals([
      "github.register_authentication_key",
      "github.register_signing_key",
      "1password.backup",
    ]),
  ),
  paths: Schema.Struct({ authentication: Schema.String, signing: Schema.String }),
});

const home = process.env.HOME || "";
const manifest = join(home, ".config/dotfiles/identity.toml");
const receipt = join(home, ".config/dotfiles/identity.json");
const github = join(home, ".ssh/github.config");
const git = join(home, ".gitconfig.local");
const age = join(home, ".config/fnox/age.txt");
const usage = "identity init --from FILE | plan | apply | doctor | show [--json]";

class Problem extends Error {
  override name = "IdentityProblem";
}

function run(
  tool: string,
  args: Array<string>,
  input?: string,
  env: NodeJS.ProcessEnv = process.env,
) {
  const result = spawnSync(tool, args, {
    cwd: home,
    encoding: "utf8",
    input,
    env,
    timeout: 15_000,
  });

  if (result.status !== 0) {
    throw new Problem(
      `${tool} ${args[0]} failed: ${result.error?.message ?? result.signal ?? result.status}`,
    );
  }

  return result.stdout.trim();
}

function safe(path: string, privateFile = false) {
  const info = lstatSync(path, { throwIfNoEntry: false });

  if (!info) {
    return false;
  }

  if (
    !info.isFile() ||
    info.uid !== process.getuid?.() ||
    info.mode & (privateFile ? 0o077 : 0o022)
  ) {
    throw new Problem(`Unsafe file: ${path}`);
  }

  return true;
}

function provision(path: string, create: (temporary: string) => void) {
  const dir = dirname(path);
  mkdirSync(dir, { recursive: true, mode: 0o700 });
  const staging = mkdtempSync(join(dir, ".identity-"));

  try {
    const temporary = join(staging, "new");
    create(temporary);
    linkSync(temporary, path);
  } finally {
    rmSync(staging, { recursive: true, force: true });
  }
}

function save(path: string, text: string) {
  provision(path, (temporary) => writeFileSync(temporary, text, { mode: 0o600, flag: "wx" }));
}

function readManifest(path: string) {
  if (!safe(path, path === manifest)) {
    throw new Problem(`Missing manifest: ${path}`);
  }

  try {
    const data = Schema.decodeUnknownSync(Schema.Union([Application, Manifest]), {
      onExcessProperty: "error",
    })(parse(readFileSync(path, "utf8")));

    if ("github" in data) {
      return data;
    }

    if (
      !data.principal.name.trim() ||
      data.ssh?.authentication.endsWith(".pub") ||
      data.ssh?.signing.endsWith(".pub")
    ) {
      throw new Problem("Invalid identity");
    }

    return data;
  } catch {
    throw new Problem("Invalid identity TOML: check principal and SSH or GitHub App settings");
  }
}

function gitValue(field: string) {
  const result = spawnSync("git", ["config", "--file", git, "--get", field], {
    cwd: home,
    encoding: "utf8",
    timeout: 5000,
  });

  if (result.status === 1) {
    return "";
  }

  if (result.status !== 0) {
    throw new Problem(`Cannot read ${field}`);
  }

  return result.stdout.trim();
}

function sshKey(path: string) {
  const pub = run("ssh-keygen", ["-y", "-P", "", "-f", path]);
  const fingerprint = run("ssh-keygen", ["-lf", "-"], pub + "\n").split(/\s+/)[1];

  if (!fingerprint) {
    throw new Problem(`Invalid key: ${path}`);
  }

  return { pub, fingerprint };
}

function inspect(completed: Array<string>, args: Array<string>) {
  const { values, positionals } = parseArgs({
    args,
    allowPositionals: true,
    options: { from: { type: "string" }, json: { type: "boolean" } },
  });

  const [action] = positionals;

  if (
    positionals.length !== 1 ||
    !["init", "show", "plan", "doctor", "apply"].includes(action) ||
    Boolean(values.from) !== (action === "init") ||
    args[0] !== action
  ) {
    throw new Problem(usage);
  }

  if (!home.startsWith("/") || /[\s%#"]/.test(home)) {
    throw new Problem("Absolute HOME required");
  }

  for (const dir of [".config", ".config/dotfiles", ".config/git", ".ssh", ".config/fnox"]) {
    const info = lstatSync(join(home, dir), { throwIfNoEntry: false });

    if (info && (!info.isDirectory() || info.uid !== process.getuid?.() || info.mode & 0o022)) {
      throw new Problem(`Unsafe directory: ${dir}`);
    }
  }

  if (values.from) {
    const data = readManifest(resolve(values.from));

    if (safe(manifest, true)) {
      if (stringify(data) !== stringify(readManifest(manifest))) {
        throw new Problem("Identity already initialized with another manifest");
      }
    } else {
      save(manifest, stringify(data));
      completed.push("manifest.create");
    }

    return { status: "initialized", completed, manifest };
  }

  const configured = safe(manifest, true);

  if (!configured && action !== "show") {
    throw new Problem("Run identity init --from FILE first");
  }

  const data = configured ? readManifest(manifest) : undefined;

  if (data && "github" in data) {
    if (safe(receipt, true) || safe(git)) {
      throw new Problem("Use a separate service account for GitHub Apps");
    }

    return applicationIdentity(home, data, action, completed);
  }

  if (
    configured &&
    (process.env.FNOX_AGE_KEY || process.env.FNOX_AGE_KEY_FILE || process.env.FNOX_CONFIG_DIR)
  ) {
    throw new Problem(
      "Unset fnox key and config overrides before managing the default age identity",
    );
  }

  const hasGit = safe(git);

  const principal =
    data?.principal ??
    (hasGit ? { name: gitValue("user.name"), email: gitValue("user.email") } : undefined);

  const sshConfig = safe(github) ? readFileSync(github, "utf8") : "";
  const currentAuth = sshConfig.match(/^\s*IdentityFile\s+(\S+)$/m)?.[1];
  const currentSign = hasGit ? gitValue("user.signingkey") : "";

  if (configured && sshConfig && (!currentAuth || sshConfig !== githubSshConfig(currentAuth))) {
    throw new Problem("Review unmanaged SSH directives in ~/.ssh/github.config");
  }

  const pins = safe(receipt, true)
    ? Schema.decodeUnknownSync(Pins)(JSON.parse(readFileSync(receipt, "utf8")))
    : undefined;

  const paths = {
    authentication:
      data?.ssh?.authentication ??
      pins?.paths.authentication ??
      currentAuth ??
      "~/.ssh/identity_auth",
    signing:
      data?.ssh?.signing ?? pins?.paths.signing ?? (currentSign || "~/.ssh/identity_signing"),
  };

  const pending = new Set<string>(pins?.pending);
  const planned: Array<string> = [];
  const apply = action === "apply";

  function step(name: string, operation: () => void) {
    if (!apply) {
      planned.push(name);

      return;
    }

    operation();
    completed.push(name);
  }

  const keys = { authentication: "", signing: "", age: "" };

  for (const role of ["authentication", "signing"] as const) {
    const path = paths[role].replace(/^~\//, `${home}/`);

    if (
      dirname(path) !== join(home, ".ssh") ||
      !/^[a-zA-Z0-9][\w.-]*$/.test(path.slice(dirname(path).length + 1)) ||
      /\/(config|config.local|github.config|authorized_keys|known_hosts)$/i.test(path) ||
      path.endsWith(".pub")
    ) {
      throw new Problem(`Unsupported SSH ${role} path`);
    }

    paths[role] = path;

    if (!safe(path, true)) {
      if (
        pins ||
        safe(`${path}.pub`) ||
        path === currentAuth?.replace(/^~\//, `${home}/`) ||
        path === currentSign.replace(/^~\//, `${home}/`)
      ) {
        throw new Problem(`Restore missing ${role} key`);
      }

      step(`ssh.${role}.generate`, () =>
        provision(path, (temp) => {
          run("ssh-keygen", ["-q", "-t", "ed25519", "-N", "", "-C", role, "-f", temp]);
        }),
      );

      if (!apply) {
        continue;
      }
    }

    const { pub, fingerprint } = sshKey(path);

    if (pins && pins[role] !== fingerprint) {
      throw new Problem(`${role} fingerprint changed`);
    }

    keys[role] = fingerprint;

    if (!safe(`${path}.pub`)) {
      step(`ssh.${role}.public`, () => save(`${path}.pub`, pub + "\n"));
    } else if (run("ssh-keygen", ["-lf", `${path}.pub`]).split(/\s+/)[1] !== fingerprint) {
      throw new Problem(`${role} public key mismatch`);
    }
  }

  checkAge(keys, pins, step);

  if (principal && configured) {
    if (!pins) {
      pending.add("github.register_authentication_key");
      pending.add("github.register_signing_key");
      pending.add("1password.backup");
    }

    const ready = gitReady(principal, paths, keys.signing, hasGit, sshConfig);

    if (!pins) {
      step("identity.record", () =>
        save(receipt, JSON.stringify({ ...keys, paths, pending: [...pending] }) + "\n"),
      );
    }

    if (!ready) {
      step("git.configure", () => {
        run(
          process.execPath,
          [join(import.meta.dirname, "configure-git.ts"), "--non-interactive"],
          undefined,
          {
            ...process.env,
            GIT_USER_NAME: principal.name,
            GIT_USER_EMAIL: principal.email,
            GIT_SIGNING_KEY: paths.signing,
            GIT_SIGN_COMMITS: "true",
            GIT_SSH_IDENTITY_FILE: paths.authentication,
            GIT_ALLOWED_SIGNER_PRINCIPAL: principal.email,
          },
        );
      });
    }
  }

  const status = !configured
    ? "unmanaged"
    : planned.length
      ? "changes_required"
      : pending.size
        ? "needs_authorization"
        : "ready";

  if (action === "doctor" && planned.length) {
    process.exitCode = 1;
  }

  return { status, principal, paths, keys, planned, completed, pending: [...pending] };
}

function checkAge(
  keys: { age: string },
  pins: typeof Pins.Type | undefined,
  step: (name: string, operation: () => void) => void,
) {
  const legacy = ageIdentityPath();

  if (!lstatSync(age, { throwIfNoEntry: false })) {
    if (pins) {
      throw new Problem("Restore missing age identity");
    }

    if (safe(legacy, true)) {
      throw new Problem("Move the existing age identity to ~/.config/fnox/age.txt before applying");
    } else {
      step("age.generate", () =>
        provision(age, (temp) => {
          run("age-keygen", ["-o", temp]);
        }),
      );
    }
  }

  if (lstatSync(age, { throwIfNoEntry: false })) {
    const target = realpathSync(age);

    if (!safe(target, true)) {
      throw new Problem("Unsafe age identity");
    }

    keys.age = run("age-keygen", ["-y", target]);

    if (!/^age1[a-z0-9]+$/.test(keys.age)) {
      throw new Problem("Expected one age recipient");
    }

    if (pins && keys.age !== pins.age) {
      throw new Problem("Age recipient changed");
    }
  }
}

function gitReady(
  principal: typeof Manifest.Type.principal,
  paths: typeof Pins.Type.paths,
  fingerprint: string,
  hasGit: boolean,
  sshConfig: string,
) {
  const expected = {
    "user.name": principal.name,
    "user.email": principal.email,
    "user.signingkey": paths.signing,
    "commit.gpgsign": "true",
    "tag.gpgsign": "true",
    "gpg.ssh.program": join(home, ".local/libexec/dotfiles/git-ssh-sign-agentless"),
    "gpg.ssh.allowedSignersFile": join(home, ".config/git/allowed_signers.local"),
  };

  const signers = expected["gpg.ssh.allowedSignersFile"];

  if (!existsSync(expected["gpg.ssh.program"])) {
    throw new Problem("Missing Git signer; apply a dotfiles profile first");
  }

  if (hasGit) {
    const fields = run("git", ["config", "--file", git, "--name-only", "--list"]).split("\n");

    const allowed = new Set([
      ...Object.keys(expected).map((field) => field.toLowerCase()),
      "safe.directory",
    ]);

    if (fields.some((field) => field && !allowed.has(field))) {
      throw new Problem("Move custom settings out of ~/.gitconfig.local before managing it");
    }
  }

  return (
    safe(signers) &&
    fingerprint !== "" &&
    hasGit &&
    Object.entries(expected).every(([field, value]) => gitValue(field) === value) &&
    sshConfig === githubSshConfig(paths.authentication) &&
    readFileSync(signers, "utf8")
      .split("\n")
      .includes(`${principal.email} ${sshKey(paths.signing).pub}`)
  );
}

export function identity(args: Array<string>) {
  const completed: Array<string> = [];

  try {
    if (args[0] === "apply") {
      inspect([], ["plan", ...args.slice(1)]);
    }

    const report = inspect(completed, args);

    if (args[0] === "apply" && completed.length) {
      const checked = inspect([], ["doctor"]);

      if (checked.status === "changes_required") {
        throw new Problem("Local identity still differs after apply");
      }
    }

    process.stdout.write(JSON.stringify(report) + "\n");
  } catch (error) {
    process.exitCode = 1;
    process.stdout.write(
      JSON.stringify({
        status: "failed",
        completed,
        error:
          types.isNativeError(error) && error.name === "IdentityProblem"
            ? error.message
            : "Cannot read or provision local identity; check paths, permissions and identity record",
      }) + "\n",
    );
  }
}
