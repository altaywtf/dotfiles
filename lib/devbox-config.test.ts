import assert from "node:assert/strict";
import { test } from "vite-plus/test";

import { devboxConfigPath, parseDevboxConfig } from "./devbox-config.ts";

test("parses KEY=VALUE lines, strips matching quotes, and expands HOME", () => {
  const config = parseDevboxConfig(
    [
      "# comment",
      "DEVBOX_USER=example",
      'SOPS_SUDO_SECRET_FILE="$HOME/vault/sudo.sops.json"',
      "SUDO_AGE_IDENTITY_FILE='${HOME}/id.txt'",
      "lowercase=ignored",
      "",
    ].join("\r\n"),
    "/home/example",
  );

  assert.deepEqual(Object.fromEntries(config), {
    DEVBOX_USER: "example",
    SOPS_SUDO_SECRET_FILE: "/home/example/vault/sudo.sops.json",
    SUDO_AGE_IDENTITY_FILE: "/home/example/id.txt",
  });
});

test("defaults the config path under HOME unless DEVBOX_CONFIG is set", () => {
  assert.equal(
    devboxConfigPath({ HOME: "/home/example" }),
    "/home/example/.config/dotfiles/devbox.env",
  );
  assert.equal(
    devboxConfigPath({ HOME: "/home/example", DEVBOX_CONFIG: "/tmp/devbox.env" }),
    "/tmp/devbox.env",
  );
});
