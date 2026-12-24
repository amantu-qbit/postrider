import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { RpcError, type Account, type Draft, type Identity } from '$lib/ipc/client';
import { app } from './app.svelte';
import { OpenDraft, type TextView } from './draft.svelte';

const identity = (change: Partial<Identity> = {}): Identity => ({ id: 1, account_id: 1, name: 'Robin', email: 'robin@x.example', reply_to: null, signature_html: '', is_default: true, pgp_key: null, smime_cert: null, sign_by_default: false, encrypt_when_possible: false, ...change });
const begin = (change: Partial<Draft> = {}): Draft => ({
  id: 7, rev: 0, account_id: 1, identity_id: 1, related: null, thread_id: null, kind: 'new', to: [], cc: [], bcc: [], subject: '', html: '<p><br></p>', quote_html: null, quote_encrypted: false,
  plain_text: false, attachments: [], sign: false, encrypt: false, scheme: 'open_pgp', crypto_chosen: false, request_receipt: false, high_priority: false, on_server: false, updated_at: 0, ...change,
});

/** An engine that keeps drafts, and can be slow, broken or used by somebody else. */
class Engine {
  stored = new Map<number, Draft>();
  saves: { html: string; subject: string; force: boolean }[] = [];
  active = 0;
  most = 0;
  delay = 0;
  broken: RpcError | null = null;
  discarded: number[] = [];
  keys = new Set<string>();
  certificates = new Set<string>();
  /** Addresses it says nothing about, and how long it takes to say something. */
  silent = new Set<string>();
  checking = 0;
  /** The next draft that is stored gets this number. */
  number: number | null = null;
  /** How long an answer to `drafts.get` is on its way, after the draft was read. */
  reading = 0;
  /** What `drafts.attach` waits for. */
  arriving: Promise<void> | null = null;
  attached = 0;
  detached: string[] = [];
  checks: { emails: string[]; lookup: boolean }[] = [];
  call = (async (method: string, params: Record<string, unknown>) => {
    if (method === 'drafts.save') {
      const { draft, force } = params as unknown as { draft: Draft; force: boolean };
      this.most = Math.max(this.most, ++this.active);
      if (this.delay) await new Promise((r) => setTimeout(r, this.delay));
      this.active--;
      if (this.broken) throw this.broken;
      if (!force && (this.stored.get(draft.id)?.rev ?? 0) !== draft.rev) throw new RpcError({ kind: 'conflict', message: 'changed' });
      const rev = (this.stored.get(draft.id)?.rev ?? draft.rev) + 1;
      const id = this.number ?? draft.id;
      this.number = null;
      this.saves.push({ html: draft.html, subject: draft.subject, force });
      this.stored.delete(draft.id);
      this.stored.set(id, { ...draft, id, rev, thread_id: 70 });
      return { draft_id: id, rev, thread_id: 70, saved_at: 5, on_server: false };
    }
    if (method === 'drafts.get') {
      const d = this.stored.get(params.draft_id as number);
      if (this.reading) await new Promise((r) => setTimeout(r, this.reading));
      if (!d) throw new RpcError({ kind: 'not_found', message: 'gone' });
      return { ...d };
    }
    if (method === 'drafts.detach') {
      if (this.delay) await new Promise((r) => setTimeout(r, this.delay));
      if (this.broken) throw this.broken;
      this.detached.push(params.attachment_id as string);
      return {};
    }
    if (method === 'drafts.discard') { this.discarded.push(params.draft_id as number); this.stored.delete(params.draft_id as number); return { undo: 9, count: 1 }; }
    if (method === 'drafts.attach') {
      if (this.delay) await new Promise((r) => setTimeout(r, this.delay));
      await this.arriving;
      if (this.broken) throw this.broken;
      return { id: `f${++this.attached}`, name: 'a.pdf', mime: 'application/pdf', size: 10, content_id: null, preview_url: null, was_encrypted: false };
    }
    if (method === 'compose.check_recipients') {
      this.checks.push(params as never);
      // The answer says how things are now, and takes its time to arrive.
      const answer = (params.emails as string[]).filter((e) => !this.silent.has(e)).map((email) => ({ email, pgp: this.keys.has(email), smime: this.certificates.has(email), verified: false, note: null }));
      if (this.checking) await new Promise((r) => setTimeout(r, this.checking));
      return answer;
    }
    return {};
  }) as never;
}
class Text implements TextView {
  constructor(public html: string) {}
  read = () => this.html;
  write = (html: string) => { this.html = html; };
  focus = () => {};
  caret = () => [0];
  sign = () => true;
}

let engine: Engine;
let text: Text;
let d: OpenDraft;
const start = (draft = begin()) => { d = new OpenDraft(draft, 'dock', 'normal', engine.call); text = new Text(draft.html); d.mount(text); };
const type = (html: string) => { text.html = html; d.touch(); };
const wait = (ms: number) => vi.advanceTimersByTimeAsync(ms);

beforeEach(() => {
  vi.useFakeTimers();
  app.accounts = [{ id: 1, enabled: true, identities: [identity()] } as unknown as Account];
  engine = new Engine();
  start();
});
afterEach(() => { vi.useRealTimers(); });

describe('saving by itself', () => {
  it('waits for a pause of a second', async () => {
    type('a'); await wait(600);
    type('ab'); await wait(900);
    expect(engine.saves).toHaveLength(0);
    await wait(150);
    expect(engine.saves).toEqual([{ html: 'ab', subject: '', force: false }]);
    expect(d.status).toBe('saved');
  });
  it('does not wait longer than ten seconds for that pause', async () => {
    for (let i = 0; i < 30; i++) { type('x'.repeat(i + 1)); await wait(500); }
    expect(engine.saves).toHaveLength(1);
    expect(engine.saves[0]!.html.length).toBeGreaterThanOrEqual(20);
  });
  it('never has two on the way, and ends with the latest text', async () => {
    engine.delay = 3000;
    type('a'); await wait(1100);
    expect(d.status).toBe('saving');
    type('ab'); await wait(1500);
    type('abc');
    await wait(9000);
    expect(engine.most).toBe(1);
    expect(engine.saves.at(-1)!.html).toBe('abc');
    expect(d.dirty).toBe(false);
  });
  it('says nothing about changes that are not stored yet', async () => {
    type('a'); await wait(1100);
    expect(d.status).toBe('saved');
    type('ab');
    expect(d.status).toBe('idle');
  });
  it('does not store what is the same', async () => {
    type('a'); await wait(1100);
    d.touch(); await wait(1100);
    expect(engine.saves).toHaveLength(1);
    expect(d.status).toBe('saved');
  });
  it('hands back the revision exactly as it came', async () => {
    type('a'); await wait(1100);
    expect(d.draft.rev).toBe(1);
    d.change({ subject: 'x' }); await wait(1100);
    expect(d.draft.rev).toBe(2);
    expect(d.draft.thread_id).toBe(70);
  });
  it('says why it failed, keeps the text, and tries again', async () => {
    engine.broken = new RpcError({ kind: 'storage', message: 'The disk is full.' });
    type('a'); await wait(1100);
    expect(d.status).toBe('failed');
    expect(d.failure?.message).toBe('The disk is full.');
    engine.broken = null;
    await wait(5100);
    expect(engine.saves).toHaveLength(1);
    expect(d.status).toBe('saved');
    expect(d.failure).toBeNull();
  });
});

describe('leaving', () => {
  it('stores first, and says when that failed', async () => {
    type('a');
    engine.broken = new RpcError({ kind: 'storage', message: 'x' });
    expect(await d.leave()).toBe(false);
    engine.broken = null;
    expect(await d.leave()).toBe(true);
    expect(engine.saves.at(-1)!.html).toBe('a');
  });
  it('waits for the one that is on its way and stores what came after it', async () => {
    engine.delay = 2000;
    type('a'); await wait(1100);
    type('ab');
    const left = d.leave();
    await wait(5000);
    expect(await left).toBe(true);
    expect(engine.saves.map((s) => s.html)).toEqual(['a', 'ab']);
  });
  it('leaves nothing behind when nothing was written', async () => {
    d.touch();
    expect(await d.leave()).toBe(true);
    expect(engine.saves).toHaveLength(0);
    expect(engine.stored.size).toBe(0);
  });
  it('removes what was stored and then emptied again', async () => {
    type('a'); await wait(1100);
    type('<p><br></p>');
    expect(await d.leave()).toBe(true);
    expect(engine.stored.size).toBe(0);
  });
  it('never throws away an older draft because it is empty', async () => {
    engine.stored.set(7, begin({ rev: 3, html: 'x' }));
    start(begin({ rev: 3, html: 'x' }));
    type('');
    expect(await d.leave()).toBe(true);
    expect(engine.stored.get(7)!.html).toBe('');
    expect(engine.discarded).toEqual([]);
  });
  it('waits for files, and says so if one does not arrive', async () => {
    engine.delay = 3000;
    d.files.addPaths(['/tmp/a.pdf']);
    const left = d.leave();
    await wait(7000);
    expect(await left).toBe(true);
    expect(engine.stored.get(7)!.attachments).toHaveLength(1);
    engine.broken = new RpcError({ kind: 'quota', message: 'Too large.' });
    d.files.addPaths(['/tmp/b.pdf']);
    const again = d.leave();
    await wait(4000);
    expect(await again).toBe(false);
    expect(d.complaint).toMatchObject({ at: 'files', text: '“b.pdf” is not attached. Try again or remove it.' });
    // Now that it has been seen, it is no reason to stay.
    engine.broken = null;
    const last = d.leave();
    await wait(4000);
    expect(await last).toBe(true);
  });
  it('can be called off while it lasts', async () => {
    engine.delay = 3000;
    type('a');
    d.files.addPaths(['/tmp/a.pdf']);
    const left = d.leave();
    await wait(1000);
    expect(d.back()).toBe(true);
    expect(d.leaving).toBe(false);
    await wait(9000);
    expect(await left).toBe(false);
    type('ab'); await wait(5000);
    expect(engine.saves.at(-1)!.html).toBe('ab');
  });
  it('can be called off while the text itself is being stored', async () => {
    engine.delay = 3000;
    type('a');
    const left = d.leave();
    await wait(1000);
    expect(d.back()).toBe(true);
    await wait(3000);
    expect(await left).toBe(false);
    expect(engine.stored.get(7)!.html).toBe('a');
  });
  it('cannot be called off when the message is gone already', async () => {
    expect(await d.leave()).toBe(true);
    expect(d.back()).toBe(false);
  });
  it('turns what is typed in a field into a recipient', async () => {
    d.commits.add(() => { d.commits.clear(); d.change({ to: [{ name: null, email: 'ann@x.example' }] }); });
    expect(await d.leave()).toBe(true);
    expect(engine.stored.get(7)!.to).toHaveLength(1);
  });
});

describe('another device', () => {
  const elsewhere = (change: Partial<Draft>) => { const s = engine.stored.get(7)!; engine.stored.set(7, { ...s, ...change, rev: s.rev + 1 }); };
  beforeEach(async () => { type('mine'); await wait(1100); });

  it('is followed as long as nothing was changed here', async () => {
    elsewhere({ html: 'theirs', subject: 'S' });
    await d.changedElsewhere(false);
    await wait(2000);
    expect(d.conflict).toBeNull();
    expect(text.html).toBe('theirs');
    expect(d.draft.subject).toBe('S');
    expect(engine.saves).toHaveLength(1);
  });
  it('is not mistaken for our own saving', async () => {
    type('mine too');
    await d.changedElsewhere(false);
    expect(d.conflict).toBeNull();
    await wait(1100);
    expect(engine.saves).toHaveLength(2);
  });
  it('makes us ask when both have changed it, and stops saving until then', async () => {
    type('mine too');
    elsewhere({ html: 'theirs' });
    await d.changedElsewhere(false);
    expect(d.conflict).toBe('changed');
    type('mine three'); await wait(20_000);
    expect(engine.saves).toHaveLength(1);
    await d.keepMine();
    expect(engine.saves.at(-1)).toEqual({ html: 'mine three', subject: '', force: true });
    expect(d.conflict).toBeNull();
    type('mine four'); await wait(1100);
    expect(engine.saves.at(-1)).toEqual({ html: 'mine four', subject: '', force: false });
  });
  it('is found out by saving, even without news of it', async () => {
    elsewhere({ html: 'theirs' });
    type('mine too'); await wait(1100);
    expect(d.conflict).toBe('changed');
    expect(d.status).toBe('idle');
    await d.takeOther();
    await wait(3000);
    expect(text.html).toBe('theirs');
    expect(engine.saves).toHaveLength(1);
    expect(d.dirty).toBe(false);
  });
  it('closes the window when the draft is gone, unless that would lose text', async () => {
    let gone = 0;
    d.ongone = () => gone++;
    engine.stored.delete(7);
    await d.changedElsewhere(true);
    expect(gone).toBe(1);
    type('mine too');
    await d.changedElsewhere(true);
    expect(gone).toBe(1);
    expect(d.conflict).toBe('gone');
    await d.keepMine();
    expect(engine.stored.get(7)!.html).toBe('mine too');
  });
  it('is not suspected when the draft only got another number', async () => {
    let gone = 0;
    d.ongone = () => gone++;
    engine.delay = 1000;
    engine.number = 12;
    d.change({ account_id: 2 }); await wait(1200);
    const news = d.changedElsewhere(true);
    await wait(2000);
    await news;
    expect(d.draft.id).toBe(12);
    expect(gone).toBe(0);
    expect(d.conflict).toBeNull();
  });
  it('does not lose what is typed while "mine" is being stored', async () => {
    elsewhere({ html: 'theirs' });
    type('mine two'); await wait(1100);
    expect(d.conflict).toBe('changed');
    engine.delay = 1000;
    const kept = d.keepMine();
    await wait(300);
    type('mine three');
    await wait(5000);
    await kept;
    expect(engine.saves.slice(-2)).toEqual([{ html: 'mine two', subject: '', force: true }, { html: 'mine three', subject: '', force: false }]);
    expect(d.dirty).toBe(false);
  });
  it('is not asked about again when "mine" could not be stored at first', async () => {
    elsewhere({ html: 'theirs' });
    type('mine two'); await wait(1100);
    engine.broken = new RpcError({ kind: 'storage', message: 'The disk is full' });
    await d.keepMine();
    expect(d.status).toBe('failed');
    engine.broken = null;
    await wait(5100);
    expect(d.conflict).toBeNull();
    expect(engine.saves.at(-1)).toEqual({ html: 'mine two', subject: '', force: true });
  });
  it('is not taken for newer when it only answers late', async () => {
    elsewhere({ html: 'theirs' });
    await d.changedElsewhere(false);
    engine.reading = 3000;
    const news = d.changedElsewhere(false);
    // Typed and stored while the answer, which knows nothing of it, is on its way.
    type('newer'); await wait(1100);
    expect(engine.saves.at(-1)!.html).toBe('newer');
    await wait(9000);
    await news;
    expect(text.html).toBe('newer');
    expect(d.conflict).toBeNull();
    type('newest'); await wait(1100);
    expect(engine.stored.get(7)!.html).toBe('newest');
  });
  it('hands its text to the editor it was written with', async () => {
    text = new Text('plain');
    const off = d.mount(text);
    d.change({ plain_text: true }); await wait(1100);
    elsewhere({ html: '<b>bold</b>', plain_text: false });
    await d.changedElsewhere(false);
    // The window for plain text goes away now, and is asked for its text one last time.
    off();
    expect(d.draft).toMatchObject({ html: '<b>bold</b>', plain_text: false });
    await wait(3000);
    expect(engine.stored.get(7)!.html).toBe('<b>bold</b>');
  });
  it('and we are both kept if nobody decides', async () => {
    elsewhere({ html: 'theirs' });
    type('mine two'); await wait(1100);
    await wait(29_000);
    expect(d.conflict).toBe('changed');
    await wait(2000);
    expect(d.conflict).toBeNull();
    expect(d.kept).toBe('changed');
    expect(engine.saves.at(-1)).toEqual({ html: 'mine two', subject: '', force: true });
  });
  it('does not keep us waiting while somebody types past the question', async () => {
    elsewhere({ html: 'theirs' });
    type('mine two'); await wait(1100);
    for (let i = 0; i < 130; i++) { type(`mine ${i}`); await wait(1000); }
    // Nothing for two minutes, then once over the other version, and from there on as always.
    const kept = engine.saves.findIndex((x) => x.force);
    expect(engine.saves[kept]!.html).toBe('mine 119');
    expect(engine.saves.filter((x) => x.force)).toHaveLength(1);
    expect(kept).toBe(1);
    expect(d.conflict).toBeNull();
  });
  it('is no reason to lose anything when there is no time for questions', async () => {
    elsewhere({ html: 'theirs' });
    type('mine two');
    expect(await d.flush(true)).toBe(true);
    expect(engine.saves.at(-1)).toEqual({ html: 'mine two', subject: '', force: true });
    engine.stored.delete(7);
    type('mine three');
    expect(await d.flush(true)).toBe(true);
    expect(engine.stored.get(7)!.html).toBe('mine three');
  });
  it('can be preferred, and then not after all', async () => {
    elsewhere({ html: 'theirs', subject: 'S' });
    type('mine two'); await wait(1100);
    const mine = await d.takeOther();
    expect(text.html).toBe('theirs');
    d.restore(mine!);
    await wait(1100);
    expect(engine.stored.get(7)).toMatchObject({ html: 'mine two', subject: '' });
    expect(d.conflict).toBeNull();
  });
  it('may only have received its copy', async () => {
    expect(d.draft.on_server).toBe(false);
    engine.stored.set(7, { ...engine.stored.get(7)!, on_server: true });
    type('more');
    await d.changedElsewhere(false);
    expect(d.draft.on_server).toBe(true);
    expect(d.conflict).toBeNull();
    expect(d.read().html).toBe('more');
  });
  it('does not notice the end we made ourselves', async () => {
    let gone = 0;
    d.ongone = () => gone++;
    expect(await d.discard()).toBe(9);
    await d.changedElsewhere(true);
    expect(gone).toBe(0);
    expect(d.conflict).toBeNull();
  });
});

describe('discarding', () => {
  it('stores what was typed last, so that undo brings back all of it', async () => {
    type('a'); await wait(1100);
    type('all of it');
    expect(await d.discard()).toBe(9);
    expect(engine.saves.at(-1)!.html).toBe('all of it');
  });
  it('has nothing to bring back when nothing was written', async () => {
    expect(await d.discard()).toBeNull();
    expect(engine.discarded).toEqual([]);
  });
  it('brings back what was in the way of another version', async () => {
    type('a'); await wait(1100);
    engine.stored.set(7, { ...engine.stored.get(7)!, html: 'theirs', rev: 9 });
    type('all of it'); await wait(1100);
    expect(d.conflict).toBe('changed');
    expect(await d.discard()).toBe(9);
    expect(engine.saves.at(-1)).toEqual({ html: 'all of it', subject: '', force: true });
  });
});

describe('what came from elsewhere', () => {
  it('has no line breaks where a header would begin', () => {
    start(begin({ subject: 'Hi\r\nBcc: evil@x.example', to: [{ name: 'Ann\nX-Y: z', email: 'ann@x.example' }] }));
    expect(d.draft.subject).toBe('Hi Bcc: evil@x.example');
    expect(d.draft.to).toEqual([{ name: 'Ann X-Y: z', email: 'ann@x.example' }]);
    d.change({ subject: 'a\u0000b' });
    expect(d.draft.subject).toBe('a b');
  });
});

describe('files', () => {
  const arrival = () => { let come = () => {}; engine.arriving = new Promise((r) => (come = r)); return come; };

  it('on their way can be taken back, and hold up nobody', async () => {
    const come = arrival();
    d.files.addPaths(['/tmp/a.pdf']); await wait(10);
    const settled = d.files.settled();
    d.files.dismiss(d.files.uploads[0]!.key);
    expect(await settled).toBe(true);
    engine.arriving = null;
    d.files.addPaths(['/tmp/b.pdf']);
    await d.files.settled();
    expect(d.draft.attachments).toHaveLength(1);
    // It arrives after all. Nobody wants it any more.
    come(); await wait(10);
    expect(d.draft.attachments).toHaveLength(1);
    expect(engine.detached).toEqual(['f2']);
  });
  it('that were removed are waited for, and said to be there if they still are', async () => {
    d.files.addPaths(['/tmp/a.pdf', '/tmp/b.pdf']); await wait(10);
    const [a, b] = d.draft.attachments;
    engine.delay = 1000;
    void d.files.remove(a!);
    let settled: boolean | null = null;
    void d.files.settled().then((out) => (settled = out));
    await wait(500);
    expect(settled).toBeNull();
    await wait(600);
    expect(settled).toBe(true);
    engine.broken = new RpcError({ kind: 'storage', message: 'x' });
    void d.files.remove(b!).catch(() => {});
    const again = d.files.settled();
    await wait(1100);
    expect(await again).toBe(false);
    expect(d.draft.attachments).toEqual([b]);
  });
});

describe('sending', () => {
  it('takes all of it along, and stores nothing after that', async () => {
    type('a'); await wait(1100);
    type('all of it');
    expect((await d.finish())!.html).toBe('all of it');
    type('too late'); await wait(20_000);
    expect(await d.flush()).toBe(true);
    expect(engine.saves.map((s) => s.html)).toEqual(['a', 'all of it']);
  });
  // The engine stores what it is given before it looks whether that can be sent.
  it('gives the engine nothing that it does not have already, so its version stays the one that is open here', async () => {
    type('a'); await wait(1100);
    type('ab');
    expect(await d.finish()).toMatchObject({ html: 'ab', rev: 2 });
    d.resume(new RpcError({ kind: 'quota', message: 'x' }));
    type('abc'); await wait(1100);
    expect([d.conflict, d.status]).toEqual([null, 'saved']);
  });
  it('stores also what nobody has written anything into, like a message that is sent once more', async () => {
    expect(await d.finish()).toMatchObject({ rev: 1 });
    expect(engine.saves).toHaveLength(1);
  });
  it('waits until it can be stored', async () => {
    type('a');
    engine.broken = new RpcError({ kind: 'storage', message: 'x' });
    expect(await d.finish()).toBeNull();
    expect(d.status).toBe('failed');
    engine.broken = null;
    expect(await d.finish()).toMatchObject({ html: 'a', rev: 1 });
  });
  it('goes on storing if it was not sent after all', async () => {
    type('a');
    await d.finish();
    d.resume(new RpcError({ kind: 'storage', message: 'x' }));
    await wait(1100);
    expect(engine.saves.at(-1)!.html).toBe('a');
  });
});

describe('a locked store', () => {
  it('is left alone from then on', async () => {
    engine.broken = new RpcError({ kind: 'storage', message: 'x' });
    type('a'); await wait(1100);
    expect(d.status).toBe('failed');
    d.drop();
    engine.broken = null;
    await wait(100_000);
    expect(engine.saves).toHaveLength(0);
  });
});

describe('protection', () => {
  const ann = { name: null, email: 'ann@x.example' };
  const ben = { name: null, email: 'ben@x.example' };
  const own = (change: Partial<Identity>) => { app.accounts = [{ id: 1, enabled: true, identities: [identity({ pgp_key: 'AB', encrypt_when_possible: true, ...change })] } as unknown as Account]; };

  it('starts by itself when everybody has a key, and never ends by itself', async () => {
    own({});
    engine.keys = new Set([ann.email]);
    d.change({ to: [ann] }); await wait(400);
    expect(d.draft.encrypt).toBe(true);
    d.change({ to: [ann, ben] }); await wait(400);
    expect(d.draft.encrypt).toBe(true);
    expect(d.protection.missing).toEqual([ben]);
    own({ encrypt_when_possible: false });
    d.change({ identity_id: 1 }); await wait(400);
    expect(d.draft.encrypt).toBe(true);
  });
  it('leaves the decision to the user once there is one', async () => {
    own({});
    engine.keys = new Set([ann.email, ben.email]);
    d.change({ to: [ann] }); await wait(400);
    d.protection.decide({ encrypt: false });
    d.change({ to: [ann, ben] }); await wait(400);
    expect(d.draft.encrypt).toBe(false);
  });
  it('is stored as soon as it begins, because the text may not lie on a server any more', async () => {
    own({});
    engine.keys = new Set([ann.email]);
    type('secret');
    d.change({ to: [ann] }); await wait(1600);
    expect(engine.stored.get(7)).toMatchObject({ encrypt: true, crypto_chosen: false });
  });
  it('is stored when the window closes before that is known', async () => {
    own({});
    engine.keys = new Set([ann.email]);
    engine.checking = 500;
    type('secret');
    d.change({ to: [ann] });
    const left = d.leave();
    await wait(1000);
    expect(await left).toBe(true);
    expect(engine.stored.get(7)).toMatchObject({ encrypt: true });
  });
  it('looks for missing keys once, if they would be used', async () => {
    d.change({ to: [ann] }); await wait(400);
    expect(engine.checks).toEqual([{ emails: [ann.email], lookup: false }]);
    own({});
    d.change({ to: [ann, ben] }); await wait(400);
    expect(engine.checks.at(-1)).toEqual({ emails: [ann.email, ben.email], lookup: true });
    // The end of the search is an event like this, and must not begin another one.
    for (let i = 0; i < 3; i++) { d.protection.refresh('keys'); await wait(100); }
    expect(engine.checks.slice(2)).toEqual(Array(3).fill({ emails: [ann.email, ben.email], lookup: false }));
    d.protection.decide({ encrypt: false }); await wait(10);
    d.change({ to: [{ name: null, email: 'eve@x.example' }] }); await wait(400);
    expect(engine.checks.at(-1)).toEqual({ emails: ['eve@x.example'], lookup: false });
  });
  it('looks for keys when the user asks for encryption', async () => {
    d.change({ to: [ann] }); await wait(400);
    d.protection.decide({ encrypt: true }); await wait(10);
    expect(engine.checks.at(-1)).toEqual({ emails: [ann.email], lookup: true });
  });
  it('keeps the decision after the draft was closed and opened again', async () => {
    own({});
    engine.keys = new Set([ann.email]);
    d.change({ to: [ann] }); await wait(400);
    d.protection.decide({ encrypt: false }); await wait(1100);
    expect(engine.stored.get(7)).toMatchObject({ encrypt: false, crypto_chosen: true });
    start(engine.stored.get(7)); await wait(400);
    expect(d.draft.encrypt).toBe(false);
  });
  it('goes on by itself after only the signature was decided about', async () => {
    own({ sign_by_default: true });
    engine.keys = new Set([ann.email]);
    d.protection.decide({ sign: false });
    expect(d.draft.crypto_chosen).toBe(false);
    d.change({ to: [ann] }); await wait(400);
    expect(d.draft).toMatchObject({ encrypt: true, sign: false });
  });
  it('brings a signature along, which goes with it, unless the user has decided about that', async () => {
    own({});
    engine.keys = new Set([ann.email]);
    d.change({ to: [ann] }); await wait(400);
    expect(d.draft).toMatchObject({ encrypt: true, sign: true });
    d.protection.decide({ encrypt: false });
    expect(d.draft).toMatchObject({ encrypt: false, sign: false });
    d.protection.decide({ encrypt: true });
    expect(d.draft).toMatchObject({ encrypt: true, sign: true });
    d.protection.decide({ sign: false });
    d.protection.decide({ encrypt: false });
    d.protection.decide({ encrypt: true });
    expect(d.draft).toMatchObject({ encrypt: true, sign: false });
  });
  it('keeps the decision when the draft gets another number', async () => {
    own({});
    engine.keys = new Set([ann.email]);
    d.change({ to: [ann] }); await wait(400);
    d.protection.decide({ encrypt: false });
    engine.number = 15;
    await d.flush();
    expect(d.draft.id).toBe(15);
    d.protection.refresh('keys'); await wait(400);
    expect(d.draft.encrypt).toBe(false);
  });
  it('alone is no reason to keep a message', async () => {
    own({});
    engine.keys = new Set([ann.email]);
    start(begin({ id: 8, to: [ann], kind: 'reply' })); await wait(400);
    expect(d.draft.encrypt).toBe(true);
    expect(await d.leave()).toBe(true);
    expect(engine.saves).toHaveLength(0);
  });
  it('is not promised without a key of our own', async () => {
    own({ pgp_key: null, sign_by_default: true });
    engine.keys = new Set([ann.email]);
    start(begin({ id: 9, to: [ann], sign: true })); await wait(400);
    expect(d.draft.encrypt).toBe(false);
    expect(d.draft.sign).toBe(false);
  });

  // What was decided is remembered by number, so these have their own.
  it('signs only with a key, and says so instead of leaving it out', async () => {
    start(begin({ id: 31 }));
    d.protection.decide({ sign: true });
    d.change({ to: [ann] }); await wait(400);
    expect(d.draft.sign).toBe(true);
    expect(d.protection.blocked).toBe(true);
    own({});
    expect(d.protection.blocked).toBe(false);
  });
  it('signs with the certificate if that is all there is', async () => {
    start(begin({ id: 32 }));
    own({ pgp_key: null, smime_cert: 'CD' });
    engine.keys = new Set([ann.email]);
    d.change({ to: [ann] }); await wait(400);
    d.protection.decide({ sign: true });
    expect([d.draft.scheme, d.draft.encrypt, d.protection.blocked]).toEqual(['smime', false, false]);
  });
  it('takes the standard that everybody can read', async () => {
    start(begin({ id: 33 }));
    own({ smime_cert: 'CD' });
    engine.keys = new Set([ann.email]);
    engine.certificates = new Set([ann.email, ben.email]);
    d.change({ to: [ann] }); await wait(400);
    expect([d.draft.scheme, d.draft.encrypt]).toEqual(['open_pgp', true]);
    d.change({ to: [ann, ben] }); await wait(400);
    expect([d.draft.scheme, d.protection.blocked]).toEqual(['smime', false]);
    // Unless the user chose one.
    d.protection.decide({ scheme: 'open_pgp' });
    d.change({ to: [ben] }); await wait(400);
    expect([d.draft.scheme, d.protection.missing]).toEqual(['open_pgp', [ben]]);
  });
  it('looks again if somebody joins meanwhile, and takes silence for no key', async () => {
    start(begin({ id: 35, encrypt: true, to: [ann] }));
    own({});
    engine.keys = new Set([ann.email, ben.email]);
    engine.silent.add(ben.email);
    engine.checking = 300;
    const looking = d.protection.look();
    await wait(100);
    d.change({ to: [ann, ben] });
    await wait(500);
    await looking;
    expect(d.protection.missing).toEqual([ben]);
    expect(d.protection.objection?.text).toContain(ben.email);
  });
  it('does not trust an answer that is older than the news about a key', async () => {
    start(begin({ id: 38 }));
    own({});
    engine.checking = 300;
    d.change({ to: [ann] });
    await wait(300);
    expect(engine.checks).toHaveLength(1);
    engine.keys = new Set([ann.email]);
    d.protection.refresh('keys');
    await wait(1000);
    expect(d.protection.missing).toEqual([]);
    expect(d.draft.encrypt).toBe(true);
    // The same for a key that was looked for by hand.
    engine.keys = new Set([ann.email, ben.email]);
    engine.silent.add(ben.email);
    d.change({ to: [ann, ben] });
    await wait(300);
    engine.silent.clear();
    const found = d.protection.find([ben.email]);
    await wait(1000);
    await found;
    expect(d.protection.missing).toEqual([]);
  });
  it('stops complaining as soon as the reason is gone', async () => {
    start(begin({ id: 36, encrypt: true, to: [ann] }));
    own({});
    await d.protection.look();
    d.complaint = { at: 'keys' };
    d.change({ subject: 'Still no key' });
    expect(d.complaint).toEqual({ at: 'keys' });
    engine.keys = new Set([ann.email]);
    d.protection.refresh('keys'); await wait(10);
    expect(d.complaint).toBeNull();
  });
  it('objects to the original of an encrypted conversation going out in clear', () => {
    start(begin({ id: 37, to: [ann], kind: 'reply', quote_encrypted: true, quote_html: '<p>x</p>' }));
    expect(d.protection.objection?.text).toContain('can only be sent encrypted');
    d.change({ quote_html: null });
    expect(d.protection.objection).toBeNull();
    type('<div class="gmail_quote">On Monday</div>');
    d.read();
    expect(d.protection.objection).not.toBeNull();
  });
  it('answers in the standard of the original, even if that takes a key first', async () => {
    own({ pgp_key: null, smime_cert: 'CD' });
    engine.keys = new Set([ann.email]);
    start(begin({ id: 34, to: [ann], encrypt: true, quote_html: '<p>x</p>', quote_encrypted: true }));
    d.protection.refresh(); await wait(400);
    expect([d.draft.scheme, d.protection.blocked]).toEqual(['open_pgp', true]);
  });
});
