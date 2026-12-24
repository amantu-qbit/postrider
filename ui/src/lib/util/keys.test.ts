import type { Key } from '$lib/ipc/api.gen';
import { describe, expect, it } from 'vitest';
import { byOwner, commonName, compare, fileName, groups, health, ownerOf, rivals, same, standing } from './keys';

const NOW = 1_000_000_000;
const DAY = 86_400;
let n = 0;
const key = (k: Partial<Key>): Key => ({
  scheme: 'open_pgp', fingerprint: String(++n).padStart(40, '0'), user_ids: [], emails: ['kofi@mensah.example'], private: false, created: 0, expires: null, revoked: false, algorithm: '', trust: 'unverified', source: 'autocrypt',
  issuer: null, issuer_trusted: null, in_use: false, ...k,
});
const REAL = '3F0A 6D21 88B4 C9E7 1D50  92AB 6E3C 07F1 D4A8 5B76';

describe('fingerprints', () => {
  it('are shown in groups of four, however they arrive', () => {
    expect(groups('3F0A6D2188b4c9e71D5092AB6E3C07F1D4A85B76')).toEqual(['3F0A', '6D21', '88B4', 'C9E7', '1D50', '92AB', '6E3C', '07F1', 'D4A8', '5B76']);
    expect(groups(REAL)).toHaveLength(10);
    expect(same('3f0a 6d21', '3F0A6D21')).toBe(true);
    expect(same(null, null)).toBe(false);
  });

  it('are recognised in what people paste', () => {
    for (const given of [REAL, REAL.toLowerCase(), '3f:0a:6d:21:88:b4:c9:e7:1d:50:92:ab:6e:3c:07:f1:d4:a8:5b:76', `Key fingerprint = ${REAL}`, 'Fingerprint: 0x3F0A6D2188B4C9E71D5092AB6E3C07F1D4A85B76\n']) expect(compare(REAL, given)).toBe('same');
  });

  it('count only if they are whole', () => {
    // The last characters are what programs show as a short id, and what an attacker can imitate.
    for (const given of ['', 'D4A8 5B76', '6E3C 07F1 D4A8 5B76', 'no fingerprint at all']) expect(compare(REAL, given)).toBe('incomplete');
    expect(compare(REAL, REAL.replace('88B4', '88B5'))).toBe('different');
  });
});

describe('the owner', () => {
  it('is the name without the address', () => {
    expect(ownerOf(key({ user_ids: ['Dana Whitlock <dana@x.example>'], emails: ['dana@x.example'] }))).toBe('Dana Whitlock');
    expect(ownerOf(key({ user_ids: ['dana@x.example', 'Dana <dana@y.example>'], emails: ['dana@x.example'] }))).toBe('Dana');
    expect(ownerOf(key({ user_ids: ['<dana@x.example>'], emails: ['dana@x.example'] }))).toBe('dana@x.example');
    expect(ownerOf(key({ emails: [] }))).toBe('Unknown owner');
  });
  it('is found in what a certificate says', () => {
    expect(commonName('CN=mail.example.com,O=Example Ltd')).toBe('mail.example.com');
    expect(commonName('C=GB, O="Example, Ltd", CN="mail.example.com"')).toBe('mail.example.com');
    expect(commonName('O=Example')).toBe('O=Example');
  });
  it('cannot be made to look like somebody else with characters that nobody sees', () => {
    expect(ownerOf(key({ user_ids: ['Eve \u202Ekcoltihw anad\u202C\u200B <eve@x.example>'] }))).toBe('Eve kcoltihw anad');
    expect(ownerOf(key({ user_ids: ['\u202E'], emails: [] }))).toBe('Unknown owner');
    expect(commonName('CN=\u202Eelpmaxe\u0000')).toBe('elpmaxe');
    // These join letters in Persian and in emoji.
    expect(ownerOf(key({ user_ids: ['می\u200Cخواهم <a@x.example>'] }))).toBe('می\u200Cخواهم');
  });
  it('gives a file its name', () => {
    expect(fileName(key({ user_ids: ['Emil Sørensen (work) <e@x>'] }), false)).toBe('emil-sørensen-work-public.asc');
    expect(fileName(key({ user_ids: ['../..'], scheme: 'smime', emails: [] }), true)).toBe('key-private.p12');
  });
});

describe('a key', () => {
  it('is good until it is revoked or over', () => {
    expect(health({ revoked: true, expires: null }, NOW)).toBe('revoked');
    expect(health({ revoked: false, expires: NOW - 1 }, NOW)).toBe('expired');
    expect(health({ revoked: false, expires: NOW + DAY }, NOW)).toBe('ending');
    expect(health({ revoked: false, expires: NOW + 90 * DAY }, NOW)).toBe('good');
    expect(health({ revoked: false, expires: null }, NOW)).toBe('good');
  });

  it('has a rival in every other one for the same address that could be used', () => {
    const k = key({ in_use: true });
    // However the address is written, it is the same one.
    expect(rivals(k, [k, key({ emails: ['Kofi@Mensah.example'] })], NOW)).toHaveLength(1);
    const others = [key({ revoked: true }), key({ trust: 'rejected' }), key({ expires: NOW - DAY }), key({ emails: ['dana@x.example'] })];
    expect(rivals(k, [k, ...others], NOW)).toEqual([]);
    // One of each kind is nothing special, unless only one of them is used.
    expect(rivals(k, [k, key({ scheme: 'smime', in_use: true })], NOW)).toEqual([]);
    expect(rivals(k, [k, key({ scheme: 'smime' })], NOW)).toHaveLength(1);
  });

  it('says the most important thing about itself', () => {
    const say = (k: Key, ...others: Key[]) => standing(k, [k, ...others], NOW).text;
    const used = { in_use: true } as const;
    expect(say(key(used))).toBe('Not verified');
    expect(say(key({ ...used, trust: 'verified' }))).toBe('Verified');
    expect(say(key({ trust: 'verified', revoked: true }))).toBe('Revoked by its owner');
    expect(say(key({ private: true, revoked: true }))).toBe('Revoked');
    expect(say(key({ trust: 'rejected', revoked: true }))).toBe('Rejected by you');
    // Only the engine knows which of several is used, and why.
    expect(say(key({}), key({ ...used, trust: 'verified' }))).toBe('Not used, another key comes first');
    expect(say(key(used), key({}))).toBe('There is another key for this address');
    expect(say(key({ ...used, trust: 'verified' }), key({}))).toBe('Verified');
    expect(say(key({}))).toBe('Not used to encrypt');
  });

  it('is only vouched for by an authority that everybody trusts', () => {
    const say = (k: Key) => standing(k, [k], NOW);
    const issued = { in_use: true, scheme: 'smime', issuer: 'CN=Example CA, O=Example' } as const;
    expect(say(key({ ...issued, issuer_trusted: true, trust: 'verified' }))).toMatchObject({ text: 'Issued by Example CA', tone: 'good' });
    // Anybody can make one that says so.
    expect(say(key({ ...issued, issuer_trusted: false }))).toMatchObject({ text: 'Not verified', tone: 'plain' });
    expect(say(key({ ...issued, issuer_trusted: false, trust: 'verified' })).text).toBe('Verified');
  });

  it('comes before the ones that cannot be used', () => {
    const [a, b, c] = [key({ emails: ['a@x'], revoked: true }), key({ emails: ['c@x'] }), key({ emails: ['b@x'] })];
    expect([a, b, c].sort(byOwner)).toEqual([c, b, a]);
  });
});
