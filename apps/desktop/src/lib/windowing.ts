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

/**
 * Rows `first` to `last`, plus the `keep` rows wherever they are: a row that holds the keyboard focus or is
 * being dragged must stay in the document.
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
