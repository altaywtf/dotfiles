import { fail } from "../program.ts";
import { Effect } from "effect";

export const systemUpdater = Effect.fn("systemSoftwareUpdater")(function* (user: string) {
  if (!/^[A-Za-z0-9._-]+$/.test(user)) {
    return yield* fail(`unsupported LaunchDaemon user: ${user}`);
  }

  const label = `local.dotfiles.software-update.${user}`;

  return { label, service: `system/${label}`, plist: `/Library/LaunchDaemons/${label}.plist` };
});
