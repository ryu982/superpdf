import assert from 'node:assert/strict';
import { test } from 'node:test';
import { rowAt, rowsToMount } from '../src/lib/windowing.ts';

test('only the rows near the visible part are mounted', () => {
  const tops = [0, 100, 250, 300, 400]; // four rows of different heights
  assert.equal(rowAt(tops, -50), 0);
  assert.equal(rowAt(tops, 99), 0);
  assert.equal(rowAt(tops, 100), 1);
  assert.equal(rowAt(tops, 9999), 3);
  assert.deepEqual(rowsToMount(tops, 1, 2), [1, 2]);

  // The focused or dragged row stays; an index past the end is ignored
  assert.deepEqual(rowsToMount(tops, 1, 2, [3, null, 0, 7]), [0, 1, 2, 3]);

  // A tab without pages
  assert.deepEqual(rowsToMount([0], rowAt([0], 0), rowAt([0], 500)), []);
});
