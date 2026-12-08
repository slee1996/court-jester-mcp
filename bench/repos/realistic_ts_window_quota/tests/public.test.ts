import assert from "node:assert/strict";
import { test } from "node:test";
import {
  availableAllowance,
  classifyPressure,
  combineAllowances,
  evaluateGrant,
  pruneWindow,
} from "../quota.ts";

test("sliding window quota handles interior events cleanly", () => {
  assert.deepEqual(pruneWindow([500, 1200, 1800], 2000, 1000), [1200, 1800]);
  assert.equal(availableAllowance([1200, 1800], 2000, 1000, 5), 3);
  assert.equal(classifyPressure(0, 10), "idle");
  assert.equal(classifyPressure(4, 10), "normal");
  assert.equal(classifyPressure(9, 10), "elevated");
  assert.equal(classifyPressure(10, 10), "saturated");
  assert.equal(combineAllowances([3, -1, 4]), 7);
  const decision = evaluateGrant([1500], 2000, 1000, 4, 2);
  assert.equal(decision.granted, true);
  assert.equal(decision.remaining, 1);
});
