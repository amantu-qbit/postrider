import { expect, it, vi } from 'vitest';
import { once, onlyMeant } from './events';

it('takes a double click for one', () => {
  const run = vi.fn();
  const press = once(run);
  for (const detail of [1, 2, 3]) press({ detail } as MouseEvent);
  expect(run).toHaveBeenCalledOnce();
  // Return and the space bar count no clicks.
  press({ detail: 0 } as MouseEvent);
  expect(run).toHaveBeenCalledTimes(2);
});

it('leaves the second half of a double click alone when it lands on something else', () => {
  document.body.innerHTML = '<div role="row" id="row"><span id="words">a</span><button id="archive"><i id="icon"></i></button></div><button id="next"></button><span data-steps><button id="older"></button></span>';
  const heard = vi.fn((e: Event) => (e.target as Element).id);
  document.body.addEventListener('click', heard);
  window.addEventListener('click', onlyMeant, true);
  const press = (id: string, detail: number) => {
    heard.mockClear();
    const e = new MouseEvent('click', { bubbles: true, cancelable: true, detail });
    document.getElementById(id)!.dispatchEvent(e);
    expect(e.defaultPrevented).toBe(heard.mock.calls.length === 0);
    return heard.mock.calls.length > 0;
  };
  // The same button, wherever in it, and the same row.
  expect([press('archive', 1), press('icon', 2)]).toEqual([true, true]);
  expect([press('row', 1), press('words', 2)]).toEqual([true, true]);
  expect([press('archive', 1), press('next', 2)]).toEqual([true, false]);
  // Whoever goes on clicking there means it.
  expect(press('next', 3)).toBe(true);
  expect([press('archive', 1), press('older', 2)]).toEqual([true, true]);
  // The label of a field passes on what was clicked, and that is no click of its own.
  expect([press('archive', 1), press('next', 0), press('archive', 2)]).toEqual([true, true, true]);
  // A click that has nothing to do with the last one, and one that comes from the keyboard.
  expect([press('next', 1), press('archive', 0)]).toEqual([true, true]);
  // The same button, which would take back by now what the first half has done.
  const next = document.getElementById('next')!;
  for (const change of [() => (next.textContent = 'Less'), () => (next.ariaLabel = 'Remove star'), () => (next.ariaExpanded = 'true'), () => (next.ariaPressed = 'true'), () => (next.ariaChecked = 'true')]) {
    const first = press('next', 1);
    change();
    expect([first, press('next', 2), press('next', 3)]).toEqual([true, false, true]);
  }
  window.removeEventListener('click', onlyMeant, true);
});
