import assert from "node:assert/strict";
import { normalizeSlug } from "./strings.ts";

assert.equal(normalizeSlug("  Hello   World  "), "hello-world");
assert.equal(normalizeSlug("LIBERTY Gateway v0.7"), "liberty-gateway-v0.7");
console.log("Task B PASS");
