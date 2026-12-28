#!/usr/bin/env node
import { handOffIfActive } from "./installed-task.ts";

handOffIfActive("hygiene");

const { main } = await import("./hygiene-legacy.ts");

await main();
