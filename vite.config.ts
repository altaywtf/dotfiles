import { correctness, strict } from "@effect/tsgo/oxlint-presets";
import shared, { env, ignorePatterns } from "@uinaf/oxlint-config/effect/vite-plus";
import { homedir } from "node:os";
import { join } from "node:path";
import { defineConfig } from "vite-plus";

const miseConfig = join(homedir(), ".config/mise/config.toml");

export default defineConfig({
  test: {
    include: ["**/*.test.ts"],
    exclude: [
      "**/node_modules/**",
      "**/.git/**",
      ".claude/worktrees/**",
      ".worktrees/**",
      ...(process.platform === "darwin" ? [] : ["**/darwin/**", "homebrew/**"]),
    ],
    pool: "forks",
    maxWorkers: "50%",
    env: {
      MISE_DATA_DIR: process.env.MISE_DATA_DIR || join(homedir(), ".local/share/mise"),
      MISE_GLOBAL_CONFIG_FILE: process.env.MISE_GLOBAL_CONFIG_FILE || miseConfig,
      MISE_TRUSTED_CONFIG_PATHS: process.env.MISE_TRUSTED_CONFIG_PATHS || miseConfig,
      NODE_COMPILE_CACHE: join(import.meta.dirname, "node_modules/.cache/compile"),
    },
    testTimeout: 60_000,
    hookTimeout: 60_000,
    restoreMocks: true,
    silent: "passed-only",
    sequence: { hooks: "list" },
  },
  fmt: {
    ignorePatterns: ["chezmoi/**/*.tmpl", "chezmoi/**/modify_*", "chezmoi/**/symlink_*"],
  },
  lint: {
    extends: [shared, correctness, strict],
    env,
    ignorePatterns: [...ignorePatterns, "chezmoi/**"],
    rules: {
      "uinaf/no-comments": ["error", { allow: ["^renovate: "] }],
    },
    options: { typeCheck: true, denyWarnings: true },
  },
});
