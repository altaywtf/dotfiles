import { readFileSync } from "node:fs";
import { join } from "node:path";
import { Option, Predicate, Schema } from "effect";
import { parse as parseToml } from "smol-toml";

import type { McpOAuth } from "../mcps/entries.ts";

const CodexConfig = Schema.Struct({
  mcp_servers: Schema.Record(Schema.String, Schema.Unknown),
});

const CodexServer = Schema.Struct({ oauth: Schema.Unknown });

const CodexClient = Schema.Struct({ client_id: Schema.Unknown });

const CodexOAuth = Schema.Struct({
  client_id: Schema.String,
  callback_url: Schema.URLFromString,
});

export function codexCallbackUrl(oauth: McpOAuth): string {
  return `http://localhost:${oauth.callbackPort}/callback`;
}

function configuredOAuth<S extends Schema.ConstraintDecoder<unknown>>(
  env: NodeJS.ProcessEnv,
  name: string,
  schema: S,
): Option.Option<S["Type"]> {
  const home = env.CODEX_HOME || (env.HOME ? join(env.HOME, ".codex") : undefined);

  if (home === undefined) {
    return Option.none();
  }

  let contents: string;

  try {
    contents = readFileSync(join(home, "config.toml"), "utf8");
  } catch (error) {
    if (
      Predicate.hasProperty(error, "code") &&
      (error.code === "ENOENT" || error.code === "ENOTDIR")
    ) {
      return Option.none();
    }

    throw error;
  }

  const parsed: unknown = parseToml(contents);

  return Schema.decodeUnknownOption(CodexConfig)(parsed).pipe(
    Option.filter(({ mcp_servers }) => Object.hasOwn(mcp_servers, name)),
    Option.flatMap(({ mcp_servers }) => Schema.decodeUnknownOption(CodexServer)(mcp_servers[name])),
    Option.flatMap(({ oauth }) => Schema.decodeUnknownOption(schema)(oauth)),
  );
}

export function codexOAuthMatches(
  env: NodeJS.ProcessEnv,
  name: string,
  oauth: McpOAuth | undefined,
): boolean {
  if (oauth === undefined) {
    return Option.isNone(configuredOAuth(env, name, CodexClient));
  }

  const expected = new URL(codexCallbackUrl(oauth));

  return configuredOAuth(env, name, CodexOAuth).pipe(
    Option.exists(
      ({ client_id, callback_url }) =>
        client_id === oauth.clientId &&
        callback_url.protocol === expected.protocol &&
        callback_url.hostname === expected.hostname &&
        callback_url.port === expected.port,
    ),
  );
}
