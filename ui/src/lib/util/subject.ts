// What a conversation is about, where the message says it twice.
import { t } from '$lib/i18n/i18n.svelte';

/**
 * An encrypted message may have its real subject inside, and one that says nothing outside, such as `...`.
 * `messages`: the oldest first, `inner` as far as it is known. The outer subject of a conversation is that of
 * its first message, and answers have it with something like "Re: " in front.
 */
export function realSubject(outer: string, messages: readonly { subject: string; inner: string | null | undefined }[]): string {
  for (const { subject, inner } of messages) {
    if (!inner || !subject.endsWith(outer)) continue;
    const prefix = subject.slice(0, subject.length - outer.length);
    return inner.startsWith(prefix) ? inner.slice(prefix.length) : inner;
  }
  return outer;
}

/** What a subject is shown as. Some are empty, and some consist of characters that cannot be seen. */
export const titled = (subject: string): string => (/[^\s\p{Cc}\p{Cf}\p{M}\u115f\u1160\u2800\u3164\uffa0]/u.test(subject) ? subject : t('message.noSubject'));

/** What stands outside for a subject that is inside an encryption, perhaps as that of an answer. */
const STAND_IN = /^([\p{L}\p{N}]{1,8}\s?[:：]\s*)*(\.{3}|…|\[(\.{3}|…)\])$/u;

/** What a conversation is called. The engine finds out what encrypted ones are about, if their key is here. */
export const topic = (subject: string, encrypted: boolean): string => (encrypted && STAND_IN.test(subject.trim()) ? t('message.encryptedMessage') : titled(subject));
