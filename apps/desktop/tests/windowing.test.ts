import assert from 'node:assert/strict';
import { test } from 'node:test';
import { gapAt, rowAt, rowsToMount, scrollToKeepRow } from '../src/lib/windowing.ts';

test('only the rows near the visible part are mounted', () => {
  const tops = [0, 100, 250, 300, 400]; // four rows of different heights
  assert.equal(rowAt(tops, -50), 0);
  assert.equal(rowAt(tops, 99), 0);
  assert.equal(rowAt(tops, 100), 1);
  assert.equal(rowAt(tops, 9999), 3);
  assert.deepEqual(rowsToMount(tops, 1, 2), [1, 2]);

  // The focused row stays; an index past the end is ignored
  assert.deepEqual(rowsToMount(tops, 1, 2, [3, null, 0, 7]), [0, 1, 2, 3]);

  // A tab without pages
  assert.deepEqual(rowsToMount([0], rowAt([0], 0), rowAt([0], 500)), []);
});

test('dragged pages go to the nearest place between two others', () => {
  const tops = [0, 100, 250, 300, 400];
  assert.deepEqual([-50, 49, 50, 174, 175, 9999].map((y) => gapAt(tops, y)), [0, 0, 1, 1, 2, 4]);
});

test('the page being read keeps its place when the pages change size', () => {
  const rows = (pageHeight: number, count = 300) =>
    Array.from({ length: count + 1 }, (_, i) => i * (pageHeight + 20));
  const [normal, double] = [rows(1000), rows(2000)];
  const keep = (before: number[], after: number[], scale: number, scrollTop: number, current: number) =>
    scrollToKeepRow(before, after, scale, scrollTop, 800, current);

  // Page 100 starts 20px below the top edge of the view: it still does, however large the pages are
  assert.equal(keep(normal, double, 2, normal[99] - 20, 99), double[99] - 20);
  // Scrolled 300px into it: the same line is still at the top, and zooming back returns to the same place
  assert.equal(keep(normal, double, 2, normal[99] + 300, 99), double[99] + 600);
  assert.equal(keep(double, normal, 0.5, double[99] + 600, 99), normal[99] + 300);
  // The current page was clicked further down in the view, or only picked in the page list and is not in view
  assert.equal(keep(normal, double, 2, normal[98] + 400, 99), double[99] - 620);
  assert.equal(keep(normal, double, 2, normal[99] + 300, 250), double[99] + 600);

  // Nothing moves while the layout stays the same; when the page itself was removed, the last one left takes its place
  assert.equal(keep(normal, rows(1000), 1, normal[99] + 300, 99), normal[99] + 300);
  assert.equal(keep(normal, rows(1000, 298), 1, normal[299] + 300, 299), normal[297] + 300);
});
