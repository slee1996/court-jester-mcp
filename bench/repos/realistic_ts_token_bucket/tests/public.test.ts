import assert from "node:assert/strict";
import { test } from "node:test";
import {
  consumeBucket,
  estimateBurstWindowMs,
  refillBucket,
  resolveModeRate,
} from "../throttle.ts";

test("steady refill and consume succeed on normal forward timestamps", () => {
  const config = { capacity: 10, refillPerSec: 2 };
  const initial = { tokens: 4, updatedAtMs: 1000 };
  const refilled = refillBucket(initial, config, 2500);
  assert.equal(refilled.tokens, 7);

  const granted = consumeBucket(initial, config, 5, 2500);
  assert.equal(granted.allowed, true);
  assert.equal(granted.retryAfterMs, 0);
  assert.equal(granted.nextState.tokens, 2);

  const denied = consumeBucket(granted.nextState, config, 6, 2500);
  assert.equal(denied.allowed, false);
  assert.equal(denied.retryAfterMs, 2000);
});

test("mode rates and burst window format cleanly for active modes", () => {
  assert.equal(resolveModeRate("steady", 2), "STD:2.00");
  assert.equal(resolveModeRate("burst", 2), "BST:3.00");
  assert.equal(resolveModeRate("drain", 4), "DRN:2.00");
  assert.equal(estimateBurstWindowMs({ capacity: 10, refillPerSec: 4 }), 2500);
});
