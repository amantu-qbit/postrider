// Looking for a command by what it does, or by the key: "archive", "ctrl", "E", "g i".
import { groupNames, type Command } from '$lib/state/commands';
import { showKeys } from '$lib/state/keys';

type Known = Pick<Command, 'label' | 'group' | 'keys'>;

/** Those that have exactly the key that was typed, and the others that fit. */
export function find<T extends Known>(list: readonly T[], typed: string, show: (keys: string) => string = showKeys): { byKey: T[]; others: T[] } {
  const text = typed.trim().toLowerCase();
  if (!text) return { byKey: [], others: [...list] };
  const byKey = list.filter((c) => c.keys.some((k) => k.toLowerCase() === text || show(k).toLowerCase() === text));
  const words = text.split(/\s+/);
  const others = list.filter((c) => {
    if (byKey.includes(c)) return false;
    const starts = `${c.label} ${groupNames[c.group]}`.toLowerCase().split(/[^\p{L}\p{N}]+/u);
    // Parts of the names of keys as well, but a single letter is in nearly all of them.
    const names = c.keys.map((k) => `${show(k)} ${k.replace('Mod+', '')}`).join(' ').toLowerCase();
    return words.every((w) => starts.some((s) => s.startsWith(w)) || (w.length > 1 && names.includes(w)));
  });
  return { byKey, others };
}
