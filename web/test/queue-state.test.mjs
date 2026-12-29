import test from "node:test";
import assert from "node:assert/strict";
import {
  createShuffleOrder,
  nextSequentialIndex,
  previousSequentialIndex,
} from "../src/queue-state.js";

test("shuffle order contains each track once and keeps the current track first", () => {
  const order = createShuffleOrder(6, 2, () => 0.25);
  assert.equal(order[0], 2);
  assert.equal(new Set(order).size, 6);
  assert.deepEqual([...order].sort((a, b) => a - b), [0, 1, 2, 3, 4, 5]);
});

test("shuffle order handles an empty library and an invalid current index", () => {
  assert.deepEqual(createShuffleOrder(0, -1, () => 0), []);
  assert.equal(createShuffleOrder(3, 99, () => 0)[0], 0);
});

test("shuffle random values are clamped to valid deterministic boundaries", () => {
  const maximum = createShuffleOrder(4, 0, () => 1);
  const minimum = createShuffleOrder(4, 0, () => -1);
  for (const order of [maximum, minimum]) {
    assert.equal(order[0], 0);
    assert.deepEqual([...order].sort((a, b) => a - b), [0, 1, 2, 3]);
  }
});

test("sequential navigation stops at queue ends unless repeat-all is active", () => {
  assert.equal(nextSequentialIndex(0, 3), 1);
  assert.equal(nextSequentialIndex(2, 3), -1);
  assert.equal(nextSequentialIndex(2, 3, "all"), 0);
  assert.equal(previousSequentialIndex(0, 3), -1);
  assert.equal(previousSequentialIndex(0, 3, "all"), 2);
  assert.equal(previousSequentialIndex(2, 3), 1);
});

test("navigation rejects invalid queue and selection indexes", () => {
  assert.equal(nextSequentialIndex(-1, 3), -1);
  assert.equal(nextSequentialIndex(0, 0), -1);
  assert.equal(previousSequentialIndex(3, 3), -1);
});
