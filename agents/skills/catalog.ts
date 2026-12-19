import { Schema } from "effect";
import type { AgentLayer } from "../../profiles/model.ts";
import { decodeOr } from "../decode.ts";
import { composeLayers } from "../harness.ts";
import { readLayers } from "../layers.ts";
import { readLocalOverlay } from "../local.ts";
import { readLockFile } from "../lock.ts";
import { Skill, parseSkills } from "./entries.ts";

export type { Skill } from "./entries.ts";

const SkillLock = Schema.Struct({ version: Schema.Literal(1), skills: Schema.Array(Skill) });

export type SkillLayer = AgentLayer | "local";

export function readLayeredSkills(
  repoDir: string,
  profile: string,
  layers: ReadonlyArray<AgentLayer>,
): {
  layers: ReadonlyArray<SkillLayer>;
  skills: Array<Skill>;
  localPath?: string;
  localNames?: Array<string>;
} {
  if (layers.length === 0) {
    throw new Error(`Profile ${profile} does not manage agent skills`);
  }

  const { skills: manifests } = readLayers(repoDir);
  const selected: Array<SkillLayer> = [...layers];
  const local = readLocalOverlay(repoDir);

  if (local?.document.skills !== undefined) {
    manifests.set(
      "local",
      parseSkills(local.document.skills, `Invalid local agent overlay at ${local.path}`),
    );
    selected.push("local");
  }

  const skills = composeLayers(
    selected,
    manifests,
    (skill) => skill.name,
    (name) => {
      const sources = selected
        .flatMap((layer) => manifests.get(layer) ?? [])
        .flatMap((skill) => (skill.name === name ? [skill.source] : []));

      return `Invalid layered skills: ${name} is defined more than once (${sources.join(" and ")})`;
    },
  );

  return selected.includes("local") && local
    ? {
        layers: selected,
        skills,
        localPath: local.path,
        localNames: (manifests.get("local") ?? []).map((skill) => skill.name),
      }
    : { layers: selected, skills };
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
