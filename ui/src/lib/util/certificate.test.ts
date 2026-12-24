import { describe, expect, it } from 'vitest';
import type { CertificateProblem } from '$lib/ipc/client';
import { fingerprintLines, issuerOf, judge, lastDay, nameIn } from './certificate';

const later = Math.floor(Date.now() / 1000) + 86_400;
const own: CertificateProblem = { host: 'mail.okafor.example', port: 993, sha256: 'ab'.repeat(32), subject: 'CN=mail.okafor.example', issuer: 'CN=mail.okafor.example', not_after: later, reason: 'self-signed certificate', can_trust: true };

describe('a certificate that proves nothing', () => {
  it('is accepted only by somebody who has compared it', () => {
    const j = judge(own, null, 'app password');
    expect(j).toMatchObject({ title: 'mail.okafor.example cannot prove its identity', compare: true, accept: 'Always accept this certificate' });
    expect(j.lead).toMatch(/Your app password has not been sent there\.$/);
    expect(j.advice).toMatch(/run this server yourself/);
  });
  it('is explained by what is wrong with it', () => {
    expect(judge({ ...own, not_after: 1 }, null, 'password').advice).toMatch(/forgot to renew/);
    expect(judge({ ...own, issuer: 'CN=Intranet Root CA' }, null, 'password').advice).toMatch(/authority of their own/);
    const other = { ...own, issuer: 'CN=Public CA', reason: 'issued for *.hosting.example, hosting.example' };
    expect(judge(other, null, 'password').advice).toMatch(/lists its server under that name, go back/);
    expect(judge({ ...other, reason: `issued by an authority this computer does not trust; ${other.reason}` }, null, 'password').advice).toMatch(/authority of their own/);
  });
  it('may be good, and the clock of this computer wrong', () => {
    const wrong = /^On this computer it is .*20\d\d.* If that is wrong, set its clock/;
    for (const reason of ['expired on 2019-03-01', 'not valid before 2026-10-01', 'self-signed certificate; not valid before 2026-10-01']) {
      for (const can_trust of [true, false]) expect(judge({ ...own, reason, can_trust, not_after: reason.startsWith('e') ? 1 : later }, null, 'password').advice).toMatch(wrong);
    }
    expect(judge(own, null, 'password').advice).not.toMatch(wrong);
  });
  it('can never be accepted where the engine says so, whatever was accepted before', () => {
    for (const known of [null, own]) expect(judge({ ...own, can_trust: false }, known, 'password')).toMatchObject({ compare: false, accept: null, advice: expect.stringMatching(/no exception/) });
    expect(judge({ ...own, host: 'localhost', can_trust: false }, null, 'password').accept).toBeNull();
  });
  it('need not be compared twice, but every server needs its own yes', () => {
    expect(judge({ ...own, port: 465 }, own, 'password')).toMatchObject({ compare: false, accept: 'Accept it here as well', lead: expect.stringMatching(/accepted for port 993,.* accepted for port 465 as well/) });
    expect(judge({ ...own, host: 'smtp.okafor.example' }, own, 'password').lead).toMatch(/accepted for mail\.okafor\.example,.* for smtp\.okafor\.example as well/);
  });
  it('is no riddle on this computer', () => {
    for (const host of ['127.0.0.1', '::1', 'bridge.localhost']) expect(judge({ ...own, host, port: 1143 }, null, 'password')).toMatchObject({ title: 'Do you know this program?', compare: false, accept: 'Accept its certificate', lead: expect.stringMatching(/made its certificate itself/) });
    const lead = (c: Partial<CertificateProblem>) => judge({ ...own, host: '127.0.0.1', issuer: 'CN=Office CA', ...c }, null, 'password').lead;
    expect(lead({ not_after: 1, reason: 'expired on 1970-01-01' })).toContain('Its certificate has expired');
    expect(lead({ reason: 'issued for mail.elsewhere.example' })).toContain('Its certificate was issued for another name');
    expect(lead({ reason: 'issued by an authority this computer does not trust' })).toContain('Its certificate cannot be verified');
  });
});

describe('what stands in it', () => {
  it('is a name where it is only that, and never too long', () => {
    expect(nameIn(' CN=mail.example ')).toBe('mail.example');
    expect(nameIn('CN=mail.example,O=Example')).toBe('CN=mail.example,O=Example');
    expect(nameIn('')).toBe('Not stated');
    expect(nameIn('x'.repeat(5000))).toHaveLength(121);
    // It would read as another name.
    expect(nameIn('CN=mail.\u202eelpmaxe')).toBe('mail.elpmaxe');
    expect(issuerOf(own)).toBe('mail.okafor.example (itself)');
  });
  it('has a fingerprint in lines, and perhaps a date', () => {
    expect(fingerprintLines('ab'.repeat(32))).toEqual(Array(4).fill('AB:AB:AB:AB:AB:AB:AB:AB:').map((l: string, i) => (i === 3 ? l.slice(0, -1) : l)));
    expect(lastDay({ ...own, not_after: Number.MAX_SAFE_INTEGER })).toBe('Not readable');
  });
});
