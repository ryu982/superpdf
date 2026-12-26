// Long page lists only put the rows near the visible part into the document. Creating a row for every page
// froze the window for seconds on documents with many pages.
// `tops[i]` is where row i starts, in px; one extra entry marks where the list ends.

/** Index of the row at height `y`, limited to the first and last row. */
export function rowAt(tops: number[], y: number): number {
  let lo = 0;
  let hi = tops.length - 2;
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (tops[mid] <= y) lo = mid;
    else hi = mid - 1;
  }
  return lo;
}

/** The place between two rows that `y` is nearest to, as the index of the row after it. */
export function gapAt(tops: number[], y: number): number {
  const row = rowAt(tops, y);
  return y < (tops[row] + tops[row + 1]) / 2 ? row : row + 1;
}

/**
 * Rows `first` to `last`, plus the `keep` rows wherever they are: a row that holds the keyboard focus or is
 * being drawn on must stay in the document.
 */
export function rowsToMount(
  tops: number[],
  first: number,
  last: number,
  keep: Array<number | null> = [],
): number[] {
  const rows = new Set<number>();
  for (let i = first; i <= last; i++) rows.add(i);
  for (const i of keep) if (i !== null) rows.add(i);
  return [...rows].filter((i) => i >= 0 && i < tops.length - 1).sort((a, b) => a - b);
}

/**
 * Where to scroll when the rows move from `before` to `after`, their pages `scale` times as wide, so that row `current`
 * keeps its place: its top edge if that is in view, else the spot at the top edge of the view. When `current` itself is
 * out of view, the row at the top edge is kept instead.
 */
export function scrollToKeepRow(
  before: number[],
  after: number[],
  scale: number,
  scrollTop: number,
  viewHeight: number,
  current: number,
): number {
  const inView = before[current] < scrollTop + viewHeight && before[current + 1] > scrollTop;
  const row = inView ? current : rowAt(before, scrollTop);
  const top = before[row] - scrollTop;
  return after[Math.min(row, after.length - 2)] - (top > 0 ? top : top * scale);
}
