import { beforeEach, expect, it, vi } from 'vitest';

const zoomed = vi.hoisted(() => ({ calls: [] as (number | undefined)[], now: 100, there: true, release: [] as (() => void)[], hold: false }));
vi.mock('$lib/ipc/client', async (original) => ({
  ...(await original<object>()),
  shell: () => (zoomed.there ? {
    zoom: async (percent?: number) => {
      zoomed.calls.push(percent);
      if (zoomed.hold) await new Promise<void>((go) => zoomed.release.push(go));
      return (zoomed.now = percent ?? zoomed.now);
    }
  } : {})
}));
import { toasts } from './ui.svelte';
import { zoom } from './zoom.svelte';

const settled = () => new Promise((go) => setTimeout(go));

beforeEach(async () => {
  Object.assign(zoomed, { calls: [], now: 100, there: true, release: [], hold: false });
  toasts.clear();
  await zoom.learn();
  zoomed.calls = [];
});

it('goes from size to size and says where it is, in one place', async () => {
  zoom.step(1);
  zoom.step(1);
  expect(zoom.now).toBe(125);
  expect(toasts.items.map((t) => t.text)).toEqual(['Everything is shown at 125%']);
  zoom.step(0);
  zoom.step(-1);
  await settled();
  expect(zoomed.now).toBe(90);
  expect(toasts.items).toHaveLength(1);
});

it('stops at both ends', async () => {
  for (let i = 0; i < 20; i++) zoom.step(1);
  expect(zoom.now).toBe(200);
  for (let i = 0; i < 20; i++) zoom.step(-1);
  expect(zoom.now).toBe(50);
  await settled();
  expect(zoomed.now).toBe(50);
});

it('ends with the last wish, however long the window takes', async () => {
  zoomed.hold = true;
  zoom.set(110);
  await settled();
  zoom.set(150);
  zoom.set(175);
  zoomed.hold = false;
  zoomed.release.splice(0).forEach((go) => go());
  await settled();
  expect(zoomed.calls.at(-1)).toBe(175);
  expect(zoomed.now).toBe(175);
});

it('leaves it to the browser where there is one', async () => {
  zoomed.there = false;
  await zoom.learn();
  zoom.step(1);
  expect(zoom.now).toBeNull();
  expect(toasts.items).toHaveLength(0);
});
