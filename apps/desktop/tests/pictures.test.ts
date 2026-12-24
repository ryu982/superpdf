import assert from 'node:assert/strict';
import { test } from 'node:test';
import { PictureLoader } from '../src/lib/pictures.ts';

class FakeImage extends EventTarget {
  asked: string[] = [];
  top: number;

  constructor(top: number) {
    super();
    this.top = top;
  }
  get src() {
    return this.asked.at(-1) ?? '';
  }
  set src(url: string) {
    this.asked.push(url);
  }
  getBoundingClientRect() {
    return { top: this.top, height: 100 };
  }
}

test('pictures load a few at a time, nearest first, and skip pages already gone', async () => {
  Object.assign(globalThis, { window: { innerHeight: 1000 } });
  const loader = new PictureLoader(2);
  const add = (top: number) => {
    const img = new FakeImage(top);
    return { img, ...loader.show(img as unknown as HTMLImageElement, `at-${top}`) };
  };
  const settle = () => new Promise((resolve) => setTimeout(resolve));
  const loaded = async (img: FakeImage) => {
    img.dispatchEvent(new Event('load'));
    await settle();
  };

  const [above, middle, below, far] = [-400, 450, 700, 1500].map(add);
  await settle();
  assert.deepEqual([above, middle, below, far].map((p) => p.img.asked.length), [0, 1, 1, 0]);

  // Pages turned quickly: only the last one wanted is asked for once the first is in
  middle.update('second');
  middle.update('third');
  await settle();
  assert.deepEqual(middle.img.asked, ['at-450']);
  far.destroy();
  await loaded(middle.img);
  assert.deepEqual(middle.img.asked, ['at-450', 'third']);

  // A page removed while loading keeps its place until it is in; one removed while waiting is never asked for
  below.destroy();
  await settle();
  assert.deepEqual(above.img.asked, []);
  await loaded(below.img);
  assert.deepEqual(above.img.asked, ['at--400']);
  assert.equal(loader.busy, true);
  await loaded(middle.img);
  assert.equal(loader.busy, false, 'what is still loading lies outside the window');
  await loaded(above.img);
  assert.deepEqual(far.img.asked, []);

  // The same picture again is not loaded twice
  middle.update('third');
  await settle();
  assert.deepEqual(middle.img.asked, ['at-450', 'third']);
});
