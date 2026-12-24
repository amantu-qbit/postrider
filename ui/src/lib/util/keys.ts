// What an encryption key says about itself, in words that people can act on.
import type { IconName } from '$lib/components/icons.gen';
import type { Key } from '$lib/ipc/api.gen';
import { day } from './format';
import { visible } from './visible';

// ── Fingerprints ──

/** Some sources write it with spaces or colons, some without. */
export const plain = (fingerprint: string): string => fingerprint.replace(/[\s:]+/g, '').toUpperCase();
/** Groups of four, the way people read a fingerprint to each other. */
export const groups = (fingerprint: string): string[] => plain(fingerprint).match(/.{1,4}/g) ?? [];
export const same = (a: string | null, b: string | null): boolean => a !== null && b !== null && plain(a) === plain(b);

/** What someone pasted, next to the real one. A part of it proves nothing: short ones are easy to forge. */
export function compare(fingerprint: string, given: string): 'same' | 'different' | 'incomplete' {
  // Often there are words before it, colons or dashes in it, or `0x`.
  const found = /[0-9A-F]+$/.exec(plain(given).replace(/[:.\-–]/g, '').replace(/^.*0X/, ''))?.[0] ?? '';
  const real = plain(fingerprint);
  if (found.endsWith(real)) return 'same';
  return found.length < real.length ? 'incomplete' : 'different';
}

// ── Whose, and from where ──

/** Whose key it is: `Dana Whitlock <dana@…>` without the address. */
export function ownerOf(k: Pick<Key, 'user_ids' | 'emails'>): string {
  const name = k.user_ids.map((u) => visible(u).replace(/\s*<[^<>]*>\s*$/, '').trim()).find((n) => n !== '' && !n.includes('@'));
  return name ?? (visible(k.emails[0] ?? k.user_ids[0] ?? '') || 'Unknown owner');
}
/** `CN=mail.example.com, O=Example` → `mail.example.com` */
export const commonName = (dn: string): string => /(?:^|[,/+]\s*)CN\s*=\s*("([^"]+)"|[^,/+]+)/i.exec(visible(dn))?.slice(1).findLast(Boolean)?.trim() ?? visible(dn);
export const schemeName = (k: Pick<Key, 'scheme'>): string => (k.scheme === 'smime' ? 'S/MIME' : 'OpenPGP');

/** Where it came from. That alone proves nothing about whose it is. What belongs to the user may have been made here or imported. */
export const origin = (k: Pick<Key, 'source'>): string =>
  ({ own: 'Your own', imported: 'Imported by you', autocrypt: 'Came along with mail from this address', wkd: 'From the mail provider of this address', message: 'Was attached to a message' })[k.source];

// ── Whether it is used ──

const DAY = 86_400;
type Validity = Pick<Key, 'revoked' | 'expires'>;

/** Whether it can still be used, and whether that ends within a month. */
export function health(k: Validity, now = Date.now() / 1000): 'revoked' | 'expired' | 'ending' | 'good' {
  if (k.revoked) return 'revoked';
  if (k.expires === null) return 'good';
  return k.expires <= now ? 'expired' : k.expires < now + 30 * DAY ? 'ending' : 'good';
}
export const usable = (k: Key, now?: number): boolean => k.trust !== 'rejected' && !['revoked', 'expired'].includes(health(k, now));

/**
 * Other keys that claim an address of this one and could be used instead. One of each kind is nothing special:
 * whoever has a certificate can have an OpenPGP key, too.
 */
export function rivals(k: Key, all: readonly Key[], now?: number): Key[] {
  const own = new Set(k.emails.map((e) => e.toLowerCase()));
  return all.filter((o) => (o.scheme === k.scheme || o.in_use !== k.in_use) && !same(o.fingerprint, k.fingerprint) && usable(o, now) && o.emails.some((e) => own.has(e.toLowerCase())));
}

export interface Standing { text: string; tone: 'good' | 'plain' | 'warn' | 'bad'; icon: IconName }
/** The one thing to know about a key first, or `null` if it is simply fine. */
export function trouble(k: Key, now?: number): Standing | null {
  if (k.trust === 'rejected') return { text: 'Rejected by you', tone: 'bad', icon: 'block' };
  switch (health(k, now)) {
    case 'revoked': return { text: k.private ? 'Revoked' : 'Revoked by its owner', tone: 'bad', icon: 'block' };
    case 'expired': return { text: `Expired on ${day(k.expires!)}`, tone: 'bad', icon: 'block' };
    case 'ending': return { text: `Valid until ${day(k.expires!)}`, tone: 'warn', icon: 'warning' };
    case 'good': return null;
  }
}
/** An authority that everybody trusts says whose certificate it is. Nobody has to compare anything then. */
export const vouched = (k: Pick<Key, 'issuer_trusted'>): boolean => k.issuer_trusted === true;

/** For someone else's key. */
export function standing(k: Key, all: readonly Key[], now?: number): Standing {
  const t = trouble(k, now);
  if (t?.tone === 'bad') return t;
  const others = rivals(k, all, now);
  if (!k.in_use) return others.some((o) => o.in_use) ? { text: 'Not used, another key comes first', tone: 'warn', icon: 'warning' } : { text: 'Not used to encrypt', tone: 'plain', icon: 'key' };
  if (others.length && k.trust !== 'verified') return { text: 'There is another key for this address', tone: 'warn', icon: 'warning' };
  if (t) return t;
  if (vouched(k)) return { text: `Issued by ${commonName(k.issuer ?? '')}`, tone: 'good', icon: 'shield' };
  if (k.trust === 'verified') return { text: 'Verified', tone: 'good', icon: 'shield' };
  return { text: 'Not verified', tone: 'plain', icon: 'key' };
}

/** Those that can be used first, then by name. */
export const byOwner = (a: Key, b: Key): number => Number(usable(b)) - Number(usable(a)) || ownerOf(a).localeCompare(ownerOf(b)) || b.created - a.created;

/** For how long a key can be good, in days. 0: without end. */
export const LASTING = [{ value: 0, label: 'Without end' }, { value: 365, label: 'For a year' }, { value: 730, label: 'For two years' }, { value: 1825, label: 'For five years' }] as const;

/** For a file: `dana-whitlock-public.asc`. */
export function fileName(k: Key, secret: boolean): string {
  const who = ownerOf(k).toLowerCase().replace(/[^\p{L}\p{M}\p{N}]+/gu, '-').replace(/^-|-$/g, '') || 'key';
  return `${who}-${secret ? 'private' : 'public'}.${k.scheme === 'smime' ? (secret ? 'p12' : 'crt') : 'asc'}`;
}
