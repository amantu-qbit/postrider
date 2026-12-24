import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { toasts } from './ui.svelte';

const texts = () => toasts.items.map((t) => t.text);

describe('messages at the edge', () => {
  let busy = false;
  beforeEach(() => { vi.useFakeTimers(); busy = false; toasts.busy = () => busy; });
  afterEach(() => { toasts.clear(); vi.useRealTimers(); });

  it('go away by themselves, errors later than others', () => {
    toasts.show('Archived');
    toasts.show('Refused', { error: true });
    vi.advanceTimersByTime(6000);
    expect(texts()).toEqual(['Refused']);
    vi.advanceTimersByTime(4000);
    expect(texts()).toEqual([]);
  });

  it('make room for the next one, unless they have to be read or are not over', () => {
    toasts.show('Archived', { action: { label: 'Undo', run: () => {} } });
    toasts.show('Refused', { error: true });
    toasts.show('Sending', { until: Date.now() + 5000 });
    expect(texts()).toEqual(['Archived', 'Refused', 'Sending']);
    toasts.show('Deleted');
    expect(texts()).toEqual(['Refused', 'Sending', 'Deleted']);
    toasts.show('Undone');
    expect(texts()).toEqual(['Refused', 'Sending', 'Undone']);
    toasts.show('Importing', { seconds: 0, progress: () => null });
    toasts.show('Refused again', { error: true });
    expect(texts()).toEqual(['Undone', 'Importing', 'Refused again']);
    vi.advanceTimersByTime(60_000);
    expect(texts()).toEqual(['Importing']);
    expect(vi.getTimerCount()).toBe(0);
  });

  it('stay as long as somebody is at them, and a moment longer', () => {
    const id = toasts.show('Archived');
    vi.advanceTimersByTime(5000);
    busy = true;
    vi.advanceTimersByTime(60_000);
    expect(texts()).toEqual(['Archived']);
    // What takes its place has all of its time.
    toasts.replace(id, 'Undone');
    busy = false;
    vi.advanceTimersByTime(5900);
    expect(texts()).toEqual(['Undone']);
    vi.advanceTimersByTime(100);
    expect(texts()).toEqual([]);
  });

  it('say once what goes wrong again and again', () => {
    const full = Object.assign(new Error('The disk is full'), { kind: 'storage' });
    toasts.error(full);
    toasts.error(new Error('Refused'));
    vi.advanceTimersByTime(9000);
    toasts.error(full);
    expect(texts()).toEqual(['Refused', 'The disk is full']);
    // It has just happened, so it stays as long as if it were the first time.
    vi.advanceTimersByTime(9000);
    expect(texts()).toEqual(['The disk is full']);
  });

  it('are gone when they are dismissed, also under the pointer', () => {
    const id = toasts.show('Archived');
    busy = true;
    vi.advanceTimersByTime(10_500);
    toasts.dismiss(id);
    busy = false;
    vi.advanceTimersByTime(10_000);
    expect(texts()).toEqual([]);
    expect(vi.getTimerCount()).toBe(0);
  });
});
