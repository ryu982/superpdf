function distanceFromMiddle(img: HTMLImageElement): number {
  const box = img.getBoundingClientRect();
  return Math.abs(box.top + box.height / 2 - window.innerHeight / 2);
}

/**
 * Loads page pictures a few at a time, the one nearest the middle of the window first. A picture that is
 * gone again before its turn is never asked for, so pages the reader only flicked or scrolled past cannot
 * hold up the page they stop at. The last ones shown are kept: on coming back to a tab its pages are there at once
 * instead of blank paper.
 */
export class PictureLoader {
  private maxAtOnce: number;
  private maxKeptPixels: number;
  private afterOthers: boolean;
  /** As long as an image element holds a picture, the web view shows it anywhere without asking for it. Oldest first. */
  private kept = new Map<string, HTMLImageElement>();
  private waiting = new Map<HTMLImageElement, string>();
  private loading = new Set<HTMLImageElement>();

  /** `afterOthers`: asks a moment later than the other loaders, so that a page goes before its thumbnails. */
  constructor(maxAtOnce: number, maxKeptPixels: number, afterOthers = false) {
    this.maxAtOnce = maxAtOnce;
    this.maxKeptPixels = maxKeptPixels;
    this.afterOthers = afterOthers;
  }

  /** Whether a picture inside the window is still on its way. */
  get busy(): boolean {
    return [...this.loading, ...this.waiting.keys()].some(
      (img) => distanceFromMiddle(img) < window.innerHeight / 2,
    );
  }

  /** Svelte action that takes the place of `src`. Not for `loading="lazy"`, which may never finish. */
  show = (img: HTMLImageElement, url: string) => {
    const want = (next: string) => {
      if (this.kept.has(next)) {
        this.waiting.delete(img);
        if (img.src !== next) img.src = next;
        return;
      }
      this.waiting.set(img, next);
      this.startNextSoon();
    };
    const finish = () => {
      this.loading.delete(img);
      this.startNextSoon();
    };
    img.addEventListener('load', () => {
      void this.keep(img.src);
      finish();
    });
    img.addEventListener('error', finish);
    want(url);
    return {
      update: want,
      // One already asked for keeps its place until it is in: the request cannot be taken back
      destroy: () => this.waiting.delete(img),
    };
  };

  /** Has a picture ready for when it is to be shown. */
  keep(url: string): Promise<void> {
    const known = this.kept.get(url);
    const img = known ?? new Image();
    this.kept.delete(url);
    this.kept.set(url, img);
    let pixels = 0;
    for (const [each, { naturalWidth, naturalHeight }] of [...this.kept].reverse()) {
      pixels += naturalWidth * naturalHeight;
      if (pixels > this.maxKeptPixels) this.kept.delete(each);
    }
    if (known?.complete) return Promise.resolve();
    return new Promise((done) => {
      img.addEventListener('load', () => done());
      img.addEventListener('error', () => {
        this.kept.delete(url);
        done();
      });
      if (!known) img.src = url;
    });
  }

  forgetKept() {
    this.kept.clear();
  }

  // After the current page update: by then every picture it adds or removes is accounted for
  private startNextSoon() {
    if (this.afterOthers) setTimeout(this.startNext);
    else queueMicrotask(this.startNext);
  }

  private startNext = () => {
    while (this.loading.size < this.maxAtOnce) {
      const img = this.nearestWaiting();
      if (!img) return;
      const url = this.waiting.get(img)!;
      this.waiting.delete(img);
      if (img.src === url) continue;
      this.loading.add(img);
      img.src = url;
    }
  };

  private nearestWaiting(): HTMLImageElement | undefined {
    let nearest: HTMLImageElement | undefined;
    let shortest = Infinity;
    for (const img of this.waiting.keys()) {
      // Its previous picture is still on the way; the newest one wanted follows when that is in
      if (this.loading.has(img)) continue;
      const distance = distanceFromMiddle(img);
      if (distance < shortest) {
        nearest = img;
        shortest = distance;
      }
    }
    return nearest;
  }
}
