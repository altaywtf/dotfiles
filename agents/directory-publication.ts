import { lstatSync, mkdirSync, renameSync, rmSync } from "node:fs";
import { join } from "node:path";

function directory(path: string): boolean {
  const entry = lstatSync(path, { throwIfNoEntry: false });

  if (!entry) {
    return false;
  }

  if (!entry.isDirectory()) {
    throw new Error(`Expected a managed directory at ${path}`);
  }

  return true;
}

export function directoryPublication(root: string, destination: string) {
  const previous = join(root, ".dotfiles-previous");

  function recover(name: string): void {
    const backup = join(previous, name);

    if (!directory(previous) || !directory(backup)) {
      return;
    }

    const target = join(destination, name);

    if (directory(target)) {
      rmSync(backup, { recursive: true });
    } else {
      mkdirSync(destination, { recursive: true });
      renameSync(backup, target);
    }
  }

  function publish(name: string, staged: string): void {
    recover(name);
    const target = join(destination, name);

    if (!directory(target)) {
      renameSync(staged, target);

      return;
    }

    mkdirSync(previous, { recursive: true, mode: 0o700 });
    renameSync(target, join(previous, name));

    try {
      renameSync(staged, target);
    } finally {
      recover(name);
    }
  }

  return { recover, publish };
}
