import assert from "node:assert/strict";
import { test } from "node:test";
import {
  availableAllowance,
  classifyPressure,
  combineAllowances,
  evaluateGrant,
  pruneWindow,
} from "../quota.ts";

test("pruneWindow excludes events at exact expiry cutoff and future timestamps", () => {
  assert.deepEqual(pruneWindow([1000, 1001, 2000, 2001], 2000, 1000), [1001, 2000]);
  assert.deepEqual(pruneWindow([1000], 1000, 0), []);
});

test("classifyPressure handles zero limit and exact 0.75/1.00 thresholds", () => {
  assert.equal(classifyPressure(0, 0), "saturated");
  assert.equal(classifyPressure(0, -5), "saturated");
  assert.equal(classifyPressure(0, 4), "idle");
  assert.equal(classifyPressure(2, 4), "normal");
  assert.equal(classifyPressure(3, 4), "elevated");
  assert.equal(classifyPressure(4, 4), "saturated");
});

test("availableAllowance, evaluateGrant, and combineAllowances enforce exact boundaries", () => {
  assert.equal(availableAllowance([1000, 1500], 2000, 1000, 2), 1);
  assert.equal(availableAllowance([1500], 2000, 1000, 0), 0);

  const exactFit = evaluateGrant([1000, 1500], 2000, 1000, 4, 2);
  assert.equal(exactFit.granted, true);
  assert.equal(exactFit.remaining, 1);
  assert.equal(exactFit.band, "elevated");

  const zeroLimit = evaluateGrant([], 2000, 1000, 0, 0);
  assert.equal(zeroLimit.granted, false);
  assert.equal(zeroLimit.band, "saturated");

  const overBudget = evaluateGrant([1500, 1600], 2000, 1000, 3, 2);
  assert.equal(overBudget.granted, false);
  assert.equal(overBudget.remaining, 1);
  assert.equal(overBudget.band, "normal");

  assert.equal(combineAllowances([0, 2, -3, 5]), 7);
});
