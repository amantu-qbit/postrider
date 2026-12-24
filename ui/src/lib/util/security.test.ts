import { describe, expect, it } from 'vitest';
import type { Security } from '$lib/ipc/client';
import { badges, caution, signedElsewhen } from './security';

const none: Security = { scheme: null, encrypted: false, decrypted: false, signature: 'none', signer: null, fingerprint: null, problem: null, signed_at: null };
const from = { name: 'Bank', email: 'x@evil.example' };

const sender = ['kofi@x.example'];

describe('badges', () => {
  it('says nothing about ordinary mail', () => expect(badges(none, sender)).toEqual([]));
  it('never calls a message protected when it is not', () => {
    const bad: Partial<Security>[] = [{ encrypted: true }, { signature: 'invalid' }, { signature: 'unknown_key' }, { signature: 'valid' }, { signature: 'mismatch' }, { encrypted: true, signature: 'invalid' }];
    for (const s of bad) expect(badges({ ...none, ...s }, sender).filter((b) => b.tone === 'good')).toEqual([]);
  });
  it('says who made a signature that is not the sender’s', () => {
    const [b] = badges({ ...none, signature: 'mismatch', signer: 'Mallory <m@evil.example>', problem: 'The key does not belong to the sender.' }, sender);
    expect(b).toMatchObject({ tone: 'warn', text: 'Signed by someone else' });
    expect(b!.detail).toBe('Signed by Mallory <m@evil.example>. The key does not belong to the sender.');
  });
  it('blames nobody else for a signature by the sender that covers only a part', () => {
    for (const signer of ['Kofi <KOFI@x.example>', 'kofi@x.example']) {
      const [b] = badges({ ...none, signature: 'mismatch', signer, problem: 'Only a part is protected.' }, sender);
      expect(b).toMatchObject({ tone: 'warn', text: 'Signature in doubt' });
      expect(b!.detail).toContain('Only a part is protected.');
    }
  });
  it('keeps encryption and signature apart', () => {
    const b = badges({ ...none, scheme: 'smime', encrypted: true, decrypted: true, signature: 'invalid' }, sender);
    expect(b.map((x) => x.tone)).toEqual(['good', 'danger']);
    expect(b[0]!.detail).toContain('S/MIME');
  });
  it('says what the engine has found out, whatever the state', () => {
    const problem = 'Something is wrong with it.';
    for (const signature of ['valid', 'mismatch', 'invalid', 'unknown_key'] as const) {
      const [closed, signed] = badges({ ...none, encrypted: true, decrypted: true, signature, problem }, sender);
      expect(closed!.detail, signature).not.toContain(problem);
      expect(signed!.detail, signature).toContain(problem);
    }
    // Then it can only be about the encryption.
    for (const signature of ['none', 'trusted'] as const) {
      const [closed, signed] = badges({ ...none, encrypted: true, decrypted: true, signature, problem }, sender);
      expect(closed!.detail, signature).toContain(problem);
      expect(signed?.detail ?? '', signature).not.toContain(problem);
    }
    expect(badges({ ...none, problem: 'A part of this message is encrypted.' }, sender)).toMatchObject([{ text: 'Encrypted in part', tone: 'plain', detail: 'A part of this message is encrypted.' }]);
    // A weak key or an expired certificate is not to be missed.
    expect(badges({ ...none, signature: 'valid', problem }, sender)[0]!.tone).toBe('warn');
  });
});

it('says when something was signed if the message bears another date', () => {
  const day = 24 * 3600;
  const signed = (days: number, signature: Security['signature'] = 'trusted') => signedElsewhen({ ...none, signature, signed_at: 1000 * day - days * day }, 1000 * day);
  expect(signed(900)).toBe(100 * day);
  expect(signed(-3, 'valid')).toBe(1003 * day);
  // Clocks and time zones differ a little.
  expect(signed(0.9)).toBeNull();
  // Whoever breaks a signature can also write any date into it.
  for (const signature of ['none', 'invalid', 'mismatch', 'unknown_key'] as const) expect(signed(900, signature), signature).toBeNull();
  expect(signedElsewhen({ ...none, signature: 'trusted' }, 1000 * day)).toBeNull();
});

describe('caution', () => {
  it('shows the most serious warning only', () => {
    expect(caution([{ type: 'first_contact' }, { type: 'reply_to_differs', address: 'a@b.example' }, { type: 'forged_sender' }], from)?.title).toMatch(/forged/);
    expect(caution([{ type: 'first_contact' }, { type: 'lookalike_domain', resembles: 'bank.example' }], from)?.title).toBe('This is not bank.example');
    expect(caution([], from)).toBeNull();
  });
  it('spells a name that is written in the letters of another alphabet', () => {
    const said = caution([{ type: 'lookalike_domain', resembles: 'apple' }], { name: 'Pay', email: 'pay@аррӏе.example' });
    expect(said?.text).toBe('It comes from аррӏе.example, which only looks similar. In plain letters it is called xn--80ak6aa92e.example.');
    expect(caution([{ type: 'lookalike_domain', resembles: 'paypal.com' }], { name: null, email: 'a@paypa1.com' })?.text).toBe('It comes from paypa1.com, which only looks similar.');
  });
  it('is not fooled by a second @ or by characters that turn the text around', () => {
    expect(caution([{ type: 'forged_sender' }], { name: null, email: '"help@bank.example"@evil.example' })?.text).toContain('it is from evil.example,');
    expect(caution([{ type: 'first_contact' }], { name: null, email: 'a@\u202eelpmaxe.live' })?.text).toBe('You have not had mail from a@elpmaxe.live before.');
  });
  it('names where an answer would go', () => {
    expect(caution([{ type: 'reply_to_differs', address: 'other@b.example' }], from)?.text).toContain('other@b.example');
  });
});
