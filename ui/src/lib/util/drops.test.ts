import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Drops, SOON } from './drops';

describe('files dropped on a message', () => {
  let drops: Drops;
  let taken: string[];
  const paths = () => drops.paths(() => taken.push('paths'));
  const files = (both: boolean) => drops.files(() => taken.push('files'), both);
  beforeEach(() => { vi.useFakeTimers(); drops = new Drops(); taken = []; });
  afterEach(() => { vi.useRealTimers(); });

  it('are taken at once where only the browser has them', () => {
    files(false);
    expect(taken).toEqual(['files']);
  });
  it('are taken once where both have them, in either order', () => {
    files(true); vi.advanceTimersByTime(50); paths();
    vi.advanceTimersByTime(5000);
    expect(taken).toEqual(['paths']);
    paths(); vi.advanceTimersByTime(50); files(true);
    vi.advanceTimersByTime(5000);
    expect(taken).toEqual(['paths', 'paths']);
  });
  it('are not lost where the shell should have told, but does not', () => {
    files(true);
    expect(taken).toEqual([]);
    vi.advanceTimersByTime(SOON);
    expect(taken).toEqual(['files']);
    // Later the same files may be meant once more.
    files(true); vi.advanceTimersByTime(SOON);
    expect(taken).toEqual(['files', 'files']);
  });
});
