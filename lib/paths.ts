import { isAbsolute, relative, sep } from "node:path";

export function isInside(root: string, path: string): boolean {
  const offset = relative(root, path);

  return (
    offset === "" || (offset !== ".." && !offset.startsWith(`..${sep}`) && !isAbsolute(offset))
  );
}
