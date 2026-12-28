function distanceFromMiddle(img: HTMLImageElement): number {
  const box = img.getBoundingClientRect();
  return Math.abs(box.top + box.height / 2 - window.innerHeight / 2);
}

/** Splits the address of a picture into its page, the same for every size of it, and its width. */
function pageAndWidth(url: string): { page: string; width: number } {
  const width = /\/(\d+)\?/.exec(url)?.[1] ?? '';
  return { page: url.replace(`/${width}?`, '/?'), width: Number(width) };
}

interface KeptPicture {
  url: string;
  width: number;
  img: HTMLImageElement;
  /** Has been shown much smaller than it is: the web view has it decoded for that by now. */
  shownSmall?: boolean;
}

/**
 * Loads page pictures a few at a time, the one nearest the middle of the window first. A picture that is
 * gone again before its turn is never asked for, so pages the reader only flicked or scrolled past cannot
 * hold up the page they stop at. The last ones shown are kept: on coming back to a tab its pages are there at once
 * instead of blank paper. With more or fewer pages side by side a page needs another size: a wider picture of it will
 * do, and a narrower one stands in until the right one is there.
 */
export class PictureLoader {
  private maxAtOnce: number;
  private maxKeptPixels: number;
  private afterOthers: boolean;
  private smaller?: PictureLoader;
  /** The widest one of each page, oldest first. As long as an image element holds a picture, the web view shows it
      anywhere without asking for it. */
  private kept = new Map<string, KeptPicture>();
  private waiting = new Map<HTMLImageElement, string>();
  private loading = new Set<HTMLImageElement>();

  /** `afterOthers`: asks a moment later than the other loaders, so that a page goes before its thumbnails.
      `smaller`: has small pictures of the same pages, to stand in where this one has none. */
  constructor(maxAtOnce: number, maxKeptPixels: number, afterOthers = false, smaller?: PictureLoader) {
    this.maxAtOnce = maxAtOnce;
    this.maxKeptPixels = maxKeptPixels;
    this.afterOthers = afterOthers;
    this.smaller = smaller;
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
      const { page, width } = pageAndWidth(next);
      const kept = this.kept.get(page);
      const small = this.smaller?.kept.get(page);
      if (kept && kept.width >= width) {
        this.waiting.delete(img);
        if (!img.src && small && kept.width > 1.5 * width && !kept.shownSmall) {
          // Decoding it takes a tenth of a second or two, while the window stands still: the new view goes first
          kept.shownSmall = true;
          img.src = small.url;
          requestAnimationFrame(() =>
            setTimeout(() => {
              if (img.src === small.url) img.src = kept.url;
            }),
          );
        } else if (img.src !== kept.url) img.src = kept.url;
        return;
      }
      const standIn = kept ?? small;
      if (!img.src && standIn) img.src = standIn.url;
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
    const { page, width } = pageAndWidth(url);
    const known = this.kept.get(page);
    if (known && known.width >= width) {
      this.putLast(page, known);
      return Promise.resolve();
    }
    const img = new Image();
    return new Promise((done) => {
      img.addEventListener('load', () => {
        // A wider one may have come in meanwhile
        const now = this.kept.get(page);
        this.putLast(page, now && now.width >= width ? now : { url, width, img });
        done();
      });
      img.addEventListener('error', () => done());
      img.src = url;
    });
  }

  private putLast(page: string, picture: KeptPicture) {
    this.kept.delete(page);
    this.kept.set(page, picture);
    let pixels = 0;
    for (const [each, { img }] of [...this.kept].reverse()) {
      pixels += img.naturalWidth * img.naturalHeight;
      if (pixels > this.maxKeptPixels) this.kept.delete(each);
    }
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
