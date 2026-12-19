import { Schema } from "effect";
import { decodeOr } from "../decode.ts";

export const Skill = Schema.Struct({
  name: Schema.String.check(Schema.isPattern(/^[A-Za-z0-9][A-Za-z0-9._-]*$/)),
  source: Schema.NonEmptyString,
});

export type Skill = typeof Skill.Type;

export function parseSkills(value: Schema.Json, label: string): ReadonlyArray<Skill> {
  const skills = decodeOr(
    Schema.Array(Skill),
    value,
    `${label}: expected non-empty name/source strings`,
  );

  const names = skills.map((skill) => skill.name);

  if (new Set(names).size !== names.length) {
    throw new Error(`${label}: skill names must be unique`);
  }

  return skills;
}

const MANIFEST_SOURCE = /^(?:[A-Za-z0-9][A-Za-z0-9._-]*\/[A-Za-z0-9._-]+|https:\/\/\S+)$/;

export function parseTrackedSkills(value: Schema.Json, manifestPath: string): ReadonlyArray<Skill> {
  const label = `Invalid skills manifest at ${manifestPath}`;

  const skills = parseSkills(value, label);
  const invalid = skills.find((skill) => !MANIFEST_SOURCE.test(skill.source));

  if (invalid !== undefined) {
    throw new Error(`${label}: ${invalid.name} source must be owner/repository or an HTTPS URL`);
  }

  return skills;
}
