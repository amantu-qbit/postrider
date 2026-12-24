import type { Address, Draft } from '$lib/ipc/client';
import { describe, expect, test } from 'vitest';
import { become } from './answering';

const a = (email: string): Address => ({ name: null, email });
const emails = (list: readonly Address[] | undefined) => list?.map((x) => x.email);
const draft = (patch: Partial<Draft>): Draft => ({
  id: 1, rev: 0, account_id: 1, identity_id: 1, thread_id: 7, kind: 'reply', related: 5, to: [a('ines@x.example')], cc: [], bcc: [], subject: 'Re: Chart',
  html: '<div><br></div>', quote_html: '<div class="gmail_quote">Old</div>', quote_encrypted: false, plain_text: false, attachments: [], sign: false, encrypt: false,
  scheme: 'open_pgp', crypto_chosen: false, request_receipt: false, high_priority: false, on_server: false, updated_at: 0, ...patch,
});
const reply = draft({});
const all = draft({ kind: 'reply_all', cc: [a('hanna@x.example'), a('tobias@x.example')] });
const forward = draft({ kind: 'forward', to: [], subject: 'Fwd: Chart', quote_html: '<div class="gmail_quote">Forwarded</div>' });

describe('an answer of another kind', () => {
  test('goes to everybody, and to those the user added', () => {
    const now = { ...reply, to: [...reply.to, a('new@x.example')], bcc: [a('archive@x.example')] };
    const next = become(now, reply, all);
    expect(emails(next.to)).toEqual(['ines@x.example', 'new@x.example']);
    expect(emails(next.cc)).toEqual(['hanna@x.example', 'tobias@x.example']);
    expect(emails(next.bcc)).toEqual(['archive@x.example']);
    expect(next.kind).toBe('reply_all');
  });
  test('nobody is there twice', () => {
    const now = { ...reply, cc: [a('Hanna@x.example')] };
    expect(emails(become(now, reply, all).cc)).toEqual(['hanna@x.example', 'tobias@x.example']);
  });
  test('back to one, the others are gone', () => {
    const next = become(all, all, reply);
    expect(emails(next.to)).toEqual(['ines@x.example']);
    expect(next.cc).toEqual([]);
  });
  test('a forwarded message goes to nobody the answer went to', () => {
    const now = { ...all, to: [...all.to, a('new@x.example')] };
    const next = become(now, all, forward);
    expect([next.to, next.cc, next.bcc]).toEqual([[], [], []]);
    expect(next.subject).toBe('Fwd: Chart');
    expect(next.quote_html).toContain('Forwarded');
  });
  test('a subject the user wrote stays', () => {
    expect(become({ ...reply, subject: 'Something else' }, reply, forward)).not.toHaveProperty('subject');
  });
  test('an original the user removed only comes back for forwarding it', () => {
    const now = { ...reply, quote_html: null };
    expect(become(now, reply, all)).not.toHaveProperty('quote_html');
    expect(become(now, reply, forward).quote_html).toContain('Forwarded');
    // Unless it is in the text already.
    expect(become({ ...now, html: '<div>Yes</div><div class="gmail_quote">Old</div>' }, reply, forward)).not.toHaveProperty('quote_html');
  });
  test('what was encrypted is still known to be', () => {
    expect(become(reply, reply, { ...forward, quote_encrypted: true }).quote_encrypted).toBe(true);
  });
});
