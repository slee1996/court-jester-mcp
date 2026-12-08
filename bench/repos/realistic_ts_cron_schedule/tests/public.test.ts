import assert from "node:assert/strict";
import { test } from "node:test";
import {
  expandFieldExpr,
  fieldBounds,
  matchesSlot,
  orderSlots,
} from "../schedule.ts";

test("basic cron field bounds and single-step expressions", () => {
  assert.deepEqual(fieldBounds("minute"), [0, 59]);
  assert.deepEqual(fieldBounds("hour"), [0, 23]);
  assert.deepEqual(fieldBounds("month"), [1, 12]);
  assert.deepEqual(orderSlots([5]), [5]);
  assert.equal(matchesSlot("0-10/5", "minute", 5), true);
  assert.equal(expandFieldExpr("*/15", "minute").includes(30), true);
});
