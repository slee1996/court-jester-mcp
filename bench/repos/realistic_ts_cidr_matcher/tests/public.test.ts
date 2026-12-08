import assert from "node:assert/strict";
import { test } from "node:test";
import {
  containsAddress,
  orderPrefixes,
  parseIpv4Int,
  prefixToMask,
  scopeTag,
  summarizeSubnet,
} from "../subnet.ts";

test("ipv4 subnet helpers handle standard and boundary addresses", () => {
  assert.equal(scopeTag("private"), "PRV");
  assert.equal(scopeTag("multicast"), "MC");
  assert.equal(parseIpv4Int("10.0.0.1"), 167772161);
  assert.equal(prefixToMask(24), 0xffffff00);
  assert.equal(containsAddress("10.1.2.0", 24, "10.1.2.99"), true);
  assert.equal(containsAddress("10.1.2.0", 24, "10.1.3.1"), false);
  assert.deepEqual(orderPrefixes([24, 8, 16, 8]), [8, 8, 16, 24]);
  const summary = summarizeSubnet("192.168.1.44", 24);
  assert.equal(summary.valid, true);
  assert.equal(summary.hostCapacity, 256);
});
