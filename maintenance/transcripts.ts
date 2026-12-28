#!/usr/bin/env node
import { handOffIfActive } from "./installed-task.ts";

handOffIfActive("transcripts");

await import("./transcripts-legacy.ts");
