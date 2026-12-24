import { t } from '$lib/i18n/i18n.svelte';
/**
 * Without characters that cannot be seen themselves but change what can: some turn the text after them
 * around, so that a name reads as another one. The two that join letters stay, some languages need them.
 */
export const visible = (name: string): string => name.replace(/[\u0000-\u001f\u007f-\u009f\u061c\u200b\u200e\u200f\u202a-\u202e\u2060-\u2069\ufeff]/g, '');

/** What somebody is called: the name they gave themselves, or their address. */
export const called = (who: { name: string | null; email: string }): string => visible(who.name ?? '').trim() || visible(who.email) || t('common.unknownSender');

/** The same where several people share a line: "Ada" for "Ada Lovelace" and for "Lovelace, Ada". The engine does it like this in lists. */
export function briefly(who: { name: string | null; email: string }): string {
  const name = visible(who.name ?? '').trim();
  if (!name) return visible(who.email).split('@')[0] || called(who);
  const given = name.includes('@') ? undefined : name.slice(name.indexOf(', ') + 1).split(/\s+/).find((w) => w && !w.endsWith('.'));
  // "The Morning Post" is not "The".
  return given && [...given].length > 1 && given.toLowerCase() !== 'the' ? given : name;
}
