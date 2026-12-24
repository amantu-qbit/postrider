// Turns key presses into commands, including sequences such as "g i".
import { t } from '$lib/i18n/i18n.svelte';
import { composing } from '$lib/util/events';
import { app } from './app.svelte';
import { floating } from './ui.svelte';
import { commands, type Command } from './commands';
import { composers } from './composer.svelte';
import { conversation } from './conversation.svelte';
import { topmost } from '$lib/util/focus';

const mac = () => app.platform === 'macos' || (app.platform === 'web' && /Mac/.test(navigator.platform));

/** `Mod+k`, `Shift+i`, `#`. Shift is only named for letters: for `#` it is part of typing it. */
export function keyName(e: Pick<KeyboardEvent, 'key' | 'shiftKey' | 'ctrlKey' | 'metaKey' | 'altKey'> & { code?: string }, isMac = mac()): string | null {
  if (e.altKey || (isMac ? e.ctrlKey : e.metaKey)) return null;
  const mod = isMac ? e.metaKey : e.ctrlKey;
  if (mod && !e.shiftKey) {
    // Plus needs Shift on some keyboards and shares its key with the equals sign there, and in France so do the digits.
    if (/^(?:Digit|Numpad)0$/.test(e.code ?? '')) return 'Mod+0';
    if (/^[+=]$/.test(e.key)) return 'Mod+Plus';
    if (e.key === '-') return 'Mod+Minus';
  }
  if (mod && e.shiftKey) {
    // With Shift, digits and signs type something else on every keyboard. What is meant is the same on all.
    const digit = /^Digit(\d)$/.exec(e.code ?? '')?.[1];
    if (digit) return `Mod+Shift+${digit}`;
    if (/^[-_]$/.test(e.key)) return 'Mod+Shift+Minus';
    if (/^[+=*]$/.test(e.key)) return 'Mod+Shift+Plus';
  }
  const letter = /^\p{L}$/u.test(e.key);
  const key = letter ? e.key.toLowerCase() : e.key;
  return `${mod ? 'Mod+' : ''}${e.shiftKey && (letter || key.length > 1) ? 'Shift+' : ''}${key}`;
}

/** How a shortcut is written for people. */
export function showKeys(keys: string, isMac = mac()): string {
  const names: Record<string, string> = isMac
    ? { Mod: '⌘', Shift: '⇧', Enter: '↩', Escape: 'Esc', ArrowDown: '↓', ArrowUp: '↑', Delete: '⌦', Plus: '+', Minus: '−' }
    : { Mod: 'Ctrl', Escape: 'Esc', ArrowDown: '↓', ArrowUp: '↑', Plus: '+', Minus: '−' };
  return keys.split(' ').map((k) => k.split(/(?<=.)\+/).map((p) => names[p] ?? (p.length === 1 ? p.toUpperCase() : p)).join(isMac ? '' : '+')).reduce((first, second) => t('commands.keyThenKey', { first, second }));
}

export const typing = (t: EventTarget | null): boolean =>
  t instanceof HTMLElement && (t.isContentEditable || t instanceof HTMLTextAreaElement || t instanceof HTMLSelectElement || (t instanceof HTMLInputElement && !['checkbox', 'radio', 'button', 'range'].includes(t.type)));

let pending = '';
let timer: ReturnType<typeof setTimeout> | undefined;

/** Whether these keys do something. Without single-key shortcuts, combinations still do: nobody presses those by accident. */
export const works = (c: Pick<Command, 'always' | 'scope'>, keys: string, single = app.settings.keyboard_shortcuts): boolean =>
  single || c.always === true || c.scope !== undefined || /^(?:Mod\+|F\d)/.test(keys);

/** Finds the command for a key press. `undefined`: none; `'wait'`: the start of a sequence. */
export function match(name: string, before: string, list: readonly Command[] = commands, single = true): Command | 'wait' | undefined {
  const typed = before ? `${before} ${name}` : name;
  const outside = list.filter((c) => !c.scope);
  const hit = outside.find((c) => c.keys.includes(typed) && works(c, typed, single) && (!c.when || c.when()));
  if (hit) return hit;
  return outside.some((c) => c.keys.some((k) => k.startsWith(`${typed} `) && works(c, k, single))) ? 'wait' : undefined;
}

/** The command for a key pressed inside a message. */
export const matchWriting = (name: string, list: readonly Command[] = commands): Command | undefined =>
  list.find((c) => c.scope && c.keys.includes(name) && (!c.when || c.when()));

export function onKey(e: KeyboardEvent): void {
  // An open dialog has the keyboard to itself, also while the button that had the focus is at work and nothing has it.
  // The browser tells it of Escape.
  if (topmost()) return;
  // The palette is open, or was asked for and is still being loaded. What is typed is not meant for what is behind it.
  if (floating.overlay && e.key !== 'Escape') {
    if (e.key.length === 1 && !e.ctrlKey && !e.metaKey) e.preventDefault();
    return;
  }
  if (e.defaultPrevented || composing(e) || ['Shift', 'Control', 'Alt', 'Meta'].includes(e.key)) return;
  const name = keyName(e);
  if (!name) return;
  if (e.target instanceof Element && e.target.closest('[data-composer]')) {
    const own = matchWriting(name);
    if (own) e.preventDefault();
    // In the subject and next to the recipients, the key of a format has its general meaning, or none.
    if (own && !(own.scope === 'text' && e.target instanceof HTMLInputElement)) return own.run();
    // A single key would act on the mail behind the message, which nobody means here.
    if (!name.startsWith('Mod+')) return;
  }
  const inField = typing(e.target);
  if (inField && (!name.startsWith('Mod+') || /^Mod\+(Shift\+)?[azxcvf]$/.test(name))) return;
  // A message was asked for, and what is typed now is meant for it.
  if ((composers.opening > 0 || (conversation.asked && name !== 'Escape')) && !name.startsWith('Mod+')) { e.preventDefault(); return; }
  // A focused button or link keeps its own keys.
  if ((name === 'Enter' || name === ' ') && e.target instanceof HTMLElement && e.target.closest('button, a, summary')) return;

  const found = match(name, pending, commands, app.settings.keyboard_shortcuts) ?? (pending ? match(name, '', commands, app.settings.keyboard_shortcuts) : undefined);
  clearTimeout(timer);
  if (found === 'wait') {
    pending = name;
    timer = setTimeout(() => (pending = ''), 1500);
  } else {
    pending = '';
    if (!found) return;
    found.run();
  }
  e.preventDefault();
}
