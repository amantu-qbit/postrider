import { modals } from '$lib/util/focus';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Command } from './commands';
import { commands } from './commands';
import { composers } from './composer.svelte';
import { conversation, type ConversationHandle } from './conversation.svelte';
import { keyName, match, matchWriting, onKey, showKeys } from './keys';
import { INBOX, router } from './router.svelte';
import { floating } from './ui.svelte';

const press = (key: string, mods: Partial<Record<'shiftKey' | 'ctrlKey' | 'metaKey' | 'altKey', boolean>> = {}) =>
  ({ key, shiftKey: false, ctrlKey: false, metaKey: false, altKey: false, ...mods });

describe('keyName', () => {
  it('names letters with Shift, and symbols without', () => {
    expect(keyName(press('I', { shiftKey: true }), false)).toBe('Shift+i');
    expect(keyName(press('#', { shiftKey: true }), false)).toBe('#');
    expect(keyName(press('Enter', { shiftKey: true }), false)).toBe('Shift+Enter');
  });
  it('uses the command key on a Mac and leaves the other one alone', () => {
    expect(keyName(press('k', { metaKey: true }), true)).toBe('Mod+k');
    expect(keyName(press('k', { ctrlKey: true }), true)).toBeNull();
    expect(keyName(press('k', { ctrlKey: true }), false)).toBe('Mod+k');
    expect(keyName(press('k', { metaKey: true }), false)).toBeNull();
  });
  it('finds the digits under whatever Shift makes of them', () => {
    for (const key of ['&', '/', '7']) expect(keyName({ ...press(key, { ctrlKey: true, shiftKey: true }), code: 'Digit7' }, false)).toBe('Mod+Shift+7');
    expect(keyName({ ...press('&', { shiftKey: true }), code: 'Digit7' }, false)).toBe('&');
  });
  it('finds plus and minus wherever a keyboard has them', () => {
    // American, and German where Shift makes a star of the plus.
    for (const key of ['+', '=', '*']) expect(keyName(press(key, { ctrlKey: true, shiftKey: true }), false)).toBe('Mod+Shift+Plus');
    for (const key of ['-', '_']) expect(keyName(press(key, { ctrlKey: true, shiftKey: true }), false)).toBe('Mod+Shift+Minus');
    expect(showKeys('Mod+Shift+Plus', false)).toBe('Ctrl+Shift++');
  });
  it('finds the keys for the size of everything', () => {
    for (const key of ['+', '=']) expect(keyName(press(key, { ctrlKey: true }), false)).toBe('Mod+Plus');
    expect(keyName(press('-', { ctrlKey: true }), false)).toBe('Mod+Minus');
    // French, where the digits need Shift.
    for (const [key, code] of [['0', 'Digit0'], ['0', 'Numpad0'], ['à', 'Digit0']] as const) expect(keyName({ ...press(key, { ctrlKey: true }), code }, false)).toBe('Mod+0');
    expect(keyName(press('+'), false)).toBe('+');
    expect(showKeys('Mod+Plus', false)).toBe('Ctrl++');
  });
  it('treats caps lock like the plain letter', () => {
    expect(keyName(press('E'), false)).toBe('e');
  });
});

describe('match', () => {
  const c = (id: string, keys: string[], extra: Partial<Command> = {}): Command => ({ id, label: id, group: 'App', icon: 'check', keys, run: () => {}, ...extra });
  const list = [c('inbox', ['g i']), c('grab', ['i']), c('off', ['e'], { when: () => false }), c('on', ['e']), c('esc', ['Escape'], { always: true })];
  it('waits for the second key of a sequence', () => {
    expect(match('g', '', list)).toBe('wait');
    expect(match('i', 'g', list)).toMatchObject({ id: 'inbox' });
    expect(match('i', '', list)).toMatchObject({ id: 'grab' });
    expect(match('x', 'g', list)).toBeUndefined();
  });
  it('skips what is not possible right now', () => {
    expect(match('e', '', list)).toMatchObject({ id: 'on' });
  });
  it('keeps the essential keys when shortcuts are off', () => {
    expect(match('e', '', list, false)).toBeUndefined();
    expect(match('Escape', '', list, false)).toMatchObject({ id: 'esc' });
    expect(match('g', '', list, false)).toBeUndefined();
  });
  it('switches off single keys, not combinations', () => {
    const undo = [c('undo', ['z', 'Mod+z']), c('check', ['F5'])];
    expect(match('z', '', undo, false)).toBeUndefined();
    expect(match('Mod+z', '', undo, false)).toMatchObject({ id: 'undo' });
    expect(match('F5', '', undo, false)).toMatchObject({ id: 'check' });
  });
});

describe('keys inside a message', () => {
  const c = (id: string, keys: string[], extra: Partial<Command> = {}): Command => ({ id, label: id, group: 'App', icon: 'check', keys, run: () => {}, ...extra });
  const list = [c('palette', ['Mod+k']), c('link', ['Mod+k'], { scope: 'message' }), c('off', ['Mod+b'], { scope: 'message', when: () => false })];
  it('mean something else than outside of it', () => {
    expect(matchWriting('Mod+k', list)).toMatchObject({ id: 'link' });
    expect(match('Mod+k', '', list)).toMatchObject({ id: 'palette' });
    expect(matchWriting('Mod+b', list)).toBeUndefined();
    expect(match('Mod+b', '', list)).toBeUndefined();
  });
});

it('leaves every key to an open dialog, whatever has the focus', () => {
  const help = () => {
    const e = new KeyboardEvent('keydown', { key: '?', shiftKey: true, cancelable: true });
    onKey(e);
    return [e.defaultPrevented, floating.overlay];
  };
  const dialog = document.createElement('dialog');
  modals.add(dialog);
  expect(help()).toEqual([false, null]);
  modals.delete(dialog);
  expect(help()).toEqual([true, 'shortcuts']);
  floating.overlay = null;
});

describe('while a message opens', () => {
  /** Whether the letter arrives where it was typed. */
  const arrives = (name: string) => {
    const e = new KeyboardEvent('keydown', { key: 'e', cancelable: true });
    const place = document.createElement(name);
    place.addEventListener('keydown', onKey);
    place.dispatchEvent(e);
    return !e.defaultPrevented;
  };
  afterEach(() => { composers.opening = 0; });
  it('other fields keep their keys, and the mail behind it gets none', () => {
    composers.opening = 1;
    expect(arrives('input')).toBe(true);
    expect(arrives('textarea')).toBe(true);
    expect(arrives('div')).toBe(false);
  });
});

describe('while a conversation opens', () => {
  const press = (key: string) => onKey(new KeyboardEvent('keydown', { key, cancelable: true }));
  const handle = { reply: vi.fn(), forward: vi.fn(), step: vi.fn(), expand: vi.fn(), news: vi.fn(), go: vi.fn() } satisfies ConversationHandle;
  const show = (id: number) => { conversation.handle = handle; conversation.detail = { id, messages: [] } as unknown as typeof conversation.detail; conversation.arrived(); };
  beforeEach(() => { conversation.handle = conversation.detail = null; vi.clearAllMocks(); router.openView(INBOX); });

  it('an answer waits for it, and what is typed for that does nothing to the mail', () => {
    router.openThread(7);
    press('f');
    press('u');
    expect(router.thread).toBe(7);
    expect(handle.forward).not.toHaveBeenCalled();
    show(7);
    expect(handle.forward).toHaveBeenCalledOnce();
    conversation.arrived();
    expect(handle.forward).toHaveBeenCalledOnce();
    press('u');
    expect(router.thread).toBeNull();
  });
  it('who goes elsewhere does not want it any more, even if they come back', () => {
    router.openThread(7);
    press('f');
    press('Escape');
    expect(router.thread).toBeNull();
    router.openThread(7);
    show(7);
    expect(handle.forward).not.toHaveBeenCalled();
  });
  it('it is forgotten if there is nothing to answer', () => {
    router.openThread(7);
    press('f');
    conversation.handle = handle;
    conversation.arrived();
    show(7);
    expect(handle.forward).not.toHaveBeenCalled();
  });
  it('the one before it is not answered instead', () => {
    router.openThread(6);
    show(6);
    router.openThread(7);
    press('f');
    expect(handle.forward).not.toHaveBeenCalled();
    show(7);
    expect(handle.forward).toHaveBeenCalledOnce();
  });
});

describe('the command list', () => {
  it('has unique ids, and no key that two commands could both claim in the same place', () => {
    expect(new Set(commands.map((c) => c.id)).size).toBe(commands.length);
    // The calendar comes first where it is open, and nowhere else.
    const place = (c: Command) => (c.group === 'Calendar' ? 'calendar' : c.scope !== undefined);
    for (const inside of [false, true, 'calendar']) {
      const seen = new Map<string, string>();
      for (const c of commands.filter((x) => place(x) === inside)) for (const k of c.keys) {
        // These two are one key with two meanings, and never possible at the same time.
        if (c.id === 'delete_forever' && seen.get(k) === 'trash') continue;
        expect(seen.get(k), `${k} is used by ${seen.get(k)} and ${c.id}`).toBeUndefined();
        seen.set(k, c.id);
      }
    }
  });
  it('has no sequence that starts with a key that does something by itself', () => {
    const single = new Set(commands.flatMap((c) => c.keys).filter((k) => !k.includes(' ')));
    for (const k of commands.flatMap((c) => c.keys)) if (k.includes(' ')) expect(single.has(k.split(' ')[0]!)).toBe(false);
  });
});

it('writes keys the way each platform does', () => {
  expect(showKeys('Mod+k', true)).toBe('⌘K');
  expect(showKeys('Mod+k', false)).toBe('Ctrl+K');
  expect(showKeys('g i', false)).toBe('G then I');
  expect(showKeys('+', false)).toBe('+');
  expect(showKeys('Shift+i', false)).toBe('Shift+I');
});
