#!/usr/bin/env node
import { handOffIfActive } from "./installed-task.ts";

handOffIfActive("converge");

const { main } = await import("./converge-legacy.ts");

main();
