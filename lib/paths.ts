import { isAbsolute, relative } from "node:path";

export function isInside(root: string, path: string): boolean {
  const offset = relative(root, path);

  return offset === "" || (!offset.startsWith("..") && !isAbsolute(offset));
}
