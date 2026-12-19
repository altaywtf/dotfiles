import { readFileSync } from "node:fs";
import { Option, Result, Schema, SchemaIssue, SchemaTransformation } from "effect";
import { errorMessage } from "../lib/diagnostics.ts";

const formatIssues = SchemaIssue.makeFormatterStandardSchemaV1();

export function decodeOrThrow<S extends Schema.ConstraintDecoder<unknown>>(
  schema: S,
  input: Schema.Json,
  describe: (detail: string, path: string) => string,
): S["Type"] {
  const result = Schema.decodeResult(schema)(input);

  if (Result.isSuccess(result)) {
    return result.success;
  }

  const [issue] = formatIssues(result.failure.issue).issues;
  const path = issue?.path?.map(String).join(".") ?? "";
  throw new Error(describe(issue?.message ?? result.failure.message, path), {
    cause: result.failure,
  });
}

export function decodeOr<S extends Schema.ConstraintDecoder<unknown>>(
  schema: S,
  input: Schema.Json,
  message: string,
): S["Type"] {
  return Option.getOrThrowWith(Schema.decodeOption(schema)(input), () => new Error(message));
}

export function readJsonFile(path: string, label: string): Schema.Json {
  let contents: string;

  try {
    contents = readFileSync(path, "utf8");
  } catch (error) {
    throw new Error(`${label}: ${errorMessage(error)}`, { cause: error });
  }

  return decodeOrThrow(
    Schema.fromJsonString(Schema.Json),
    contents,
    (detail) => `${label}: ${detail}`,
  );
}

const UnknownRecord = Schema.Record(Schema.String, Schema.Unknown);

type UnknownRecord = typeof UnknownRecord.Type;

export function ClosedStruct<const Fields extends Schema.Struct.Fields>(
  fields: Fields,
  messages: { notObject: string; unsupported: (keys: string) => string },
) {
  const known = new Set(Object.keys(fields));

  return UnknownRecord.annotate({ message: messages.notObject })
    .check(
      Schema.makeFilter((input: UnknownRecord) => {
        const unknownKeys = Object.keys(input).filter((key) => !known.has(key));

        return unknownKeys.length === 0 || messages.unsupported(unknownKeys.join(", "));
      }),
    )
    .pipe(
      Schema.decodeTo(Schema.Struct(fields), SchemaTransformation.passthrough({ strict: false })),
    );
}
