import { Schema } from "effect";
import type { AgentLayer } from "../../profiles/model.ts";
import { decodeOr } from "../decode.ts";
import { readCategory } from "../layers.ts";
import { readLockFile } from "../lock.ts";
import { Skill, parseSkills } from "./entries.ts";

export type { Skill } from "./entries.ts";

const SkillLock = Schema.Struct({ version: Schema.Literal(1), skills: Schema.Array(Skill) });

export function readLayeredSkills(
  repoDir: string,
  profile: string,
  layers: ReadonlyArray<AgentLayer>,
) {
  if (layers.length === 0) {
    throw new Error(`Profile ${profile} does not manage agent skills`);
  }

  const { entries: skills, ...selection } = readCategory(repoDir, layers, "skills", {
    parseLocal: (value, path) => parseSkills(value, `Invalid local agent overlay at ${path}`),
    keyOf: (skill) => skill.name,
    conflict: (name, candidates) => {
      const sources = candidates.flatMap((skill) => (skill.name === name ? [skill.source] : []));

      return `Invalid layered skills: ${name} is defined more than once (${sources.join(" and ")})`;
    },
  });

  return { ...selection, skills };
}

export function readSkillLock(lockPath: string): ReadonlyArray<Skill> | undefined {
  const parsed = readLockFile(lockPath, "skills");

  if (parsed === undefined) {
    return undefined;
  }

  const { skills } = decodeOr(
    SkillLock,
    parsed,
    `Invalid managed skills lock at ${lockPath}: expected version 1 and safe name/source entries`,
  );

  const names = skills.map((skill) => skill.name);

  if (new Set(names).size !== names.length) {
    throw new Error(`Invalid managed skills lock at ${lockPath}: skill names must be unique`);
  }

  return skills;
}
