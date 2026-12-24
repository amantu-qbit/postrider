// One message being written: what it holds, and the promise that none of it gets lost.
//
// The text stays in the editor and is only read when it is stored or sent. Everything else is here,
// so that a message can move from its conversation to a window of its own without losing anything.
import { t } from '$lib/i18n/i18n.svelte';
import { rpc, RpcError, type Address, type Draft, type DraftAttachment, type Identity } from '$lib/ipc/client';
import type { Editor } from '$lib/util/editor';
import { usedPictures } from '$lib/util/pictures';
import { oneLine } from '$lib/util/recipients';
import { SvelteMap, SvelteSet } from 'svelte/reactivity';
import { app } from './app.svelte';
import { Files } from './files.svelte';
import { Protection } from './protection.svelte';
import type { Undoable } from './undo';

/** The editor, as far as the draft needs to know it. `read` gives the text in the form that is stored. */
export interface TextView {
  read(): string;
  write(html: string): void;
  focus(): void;
  /** Where the cursor is, in a form that fits the same text in another window. */
  caret(): number[];
  /**
   * Puts the signature of another sender in place of the old one. If the user has changed it, that
   * only happens with `sure`, and `false` says so.
   */
  sign(old: string, next: string, sure: boolean): boolean;
}
export type Field = 'to' | 'cc' | 'bcc';
/** What a window with a message can be asked to do, by keys, menus and the state here. */
export interface Handle {
  /** Brings the cursor to where it belongs: to what is wrong, where writing starts, or where it was. */
  focus(): void;
  /** `null` while writing plain text. */
  editor(): Editor | null;
  field(name: Field | 'from' | 'subject'): void;
  link(): void;
  color(kind: 'color' | 'highlight'): void;
  emoji(): void;
  attach(): void;
  later(): void;
  /** What protects the message, and what can be done about it. */
  lock(): void;
  /** Files the shell reports as dropped here. */
  drop(paths: readonly string[], point: { x: number; y: number }): void;
}
/** Below the conversation it answers, or in a window of its own at the bottom of the screen. */
export type Place = 'thread' | 'dock';
export type WindowState = 'normal' | 'minimised' | 'maximised';
/**
 * What has to be put right before the message can go, and where to look. What is wrong with the keys
 * is said by `protection.objection`: they are found, made and lost while the message is open.
 */
export type Complaint = { at: 'recipients' | 'files' | 'send'; text: string; detail?: string; kind?: RpcError['kind'] } | { at: 'keys' };

const PAUSE = 1_000;
const LATEST = 10_000;
/** After a failure. It only asks this computer, and until it works, what was written can be lost. */
const RETRY = [5_000, 15_000];
/** How long a question may stay open, after the last key and at all. Until then nothing is stored, and the store can lock itself after a minute. */
const UNDECIDED = 30_000;
const LONGEST = 120_000;

const others = (d: Draft) => JSON.stringify([
  d.account_id, d.identity_id, d.to, d.cc, d.bcc, d.subject, d.plain_text, d.attachments.map((a) => a.id), d.sign, d.encrypt, d.scheme, d.crypto_chosen, d.request_receipt, d.high_priority,
]);
const same = (a: Draft, b: Draft) => a.html === b.html && a.quote_html === b.quote_html && others(a) === others(b);
/** A line break in the subject or in a name could begin a header of its own, and a field of one line would not show it. */
function flat(d: Draft): Draft {
  const people = (list: Address[]) => list.map((a) => ({ name: a.name && oneLine(a.name), email: oneLine(a.email) }));
  return { ...d, subject: oneLine(d.subject), to: people(d.to), cc: people(d.cc), bcc: people(d.bcc) };
}

let keys = 0;

export class OpenDraft {
  /** Stays the same, whatever the engine calls the draft. */
  readonly key = ++keys;
  /** The message as it is now, except for the text typed since it was last read. */
  draft: Draft;
  /** The same. While a window is taken down, Svelte still shows what was there before. */
  #now: Draft;
  place: Place;
  window: WindowState;
  /** Out of sight, but not closed before everything is stored. */
  leaving = $state(false);
  /** `idle` says nothing: there are changes, or there is nothing to store yet. */
  status = $state<'idle' | 'saving' | 'saved' | 'failed'>('idle');
  failure = $state.raw<RpcError | null>(null);
  /** The stored draft is not the one that is open here. Nothing is stored until the user decides, or has had the time to. */
  conflict = $state<'changed' | 'gone' | null>(null);
  /** The same, after it was settled without the user: both versions are kept. */
  kept = $state<'changed' | 'gone' | null>(null);
  complaint = $state.raw<Complaint | null>(null);
  /** On its way out: waiting for files, or being handed over. */
  sending = $state(false);
  /** From the press of "Send" until it has gone, or comes back: what the key for undo is about. Whoever finds another one here was stopped. */
  departure: Undoable | null = null;
  /** The last thing on the way to being sent that goes on by itself: ends when that is done, or needs the user. */
  handover: Promise<void> = Promise.resolve();
  /** Fields that are shown although they are empty. */
  shown = $state({ cc: false, bcc: false, subject: true });
  /** Where the cursor goes when the window gets the keyboard next. `null`: where it was. */
  focusOn: 'to' | 'subject' | 'text' | null;
  readonly files: Files;
  readonly protection: Protection;

  /** Called when the draft was removed elsewhere and nothing here is lost by closing. */
  ongone: () => void = () => {};
  /** Turns what is typed in a recipient field into a recipient. Set by the fields. */
  readonly commits = new Set<() => void>();
  /** Names that were typed faster than the suggestions for them arrive. They end as a contact, or stay as they are. */
  readonly asking = new SvelteMap<Address, Promise<void>>();
  /** Set by the window, for as long as there is one. */
  handle = $state.raw<Handle | null>(null);
  /** Where the cursor was in the text, for when the message changes its place. */
  caret: number[] | null = null;
  /** Pictures that are or were in the text. They are not listed as files, and removed when the text goes without them. */
  readonly pictures = new SvelteSet<string>();
  /** Pasted pictures by the address they came with. Undo can bring that one back after they are attached. */
  readonly pasted = new Map<string, string>();
  /** What it was asked for with, to know the same request when it comes again. */
  origin: string | null = null;
  /** Another device began it, and its version is on the server until this one is stored. */
  adopted = false;

  #call: typeof rpc;
  #view: TextView | null = null;
  /** As the engine has it, and as it was before anybody wrote anything. */
  #stored: Draft;
  #start: Draft;
  /** Created here, so an empty one is nobody's loss. */
  #fresh: boolean;
  #version = 0;
  #saved = 0;
  #waiting = 0;
  #timer: ReturnType<typeof setTimeout> | undefined;
  #running: Promise<boolean> | null = null;
  #failures = 0;
  /** This version counts, whatever is stored. The engine is told so until it has it. */
  #mine = false;
  /** Being sent or thrown away by us, so news of its end is no news. */
  #ending = false;

  constructor(from: Draft, place: Place = 'dock', window: WindowState = 'normal', call: typeof rpc = rpc) {
    const draft = flat(from);
    this.draft = $state.raw(draft);
    this.#now = draft;
    this.place = $state(place);
    this.window = $state(window);
    this.#stored = this.#start = draft;
    this.#fresh = draft.rev === 0;
    this.#call = call;
    this.shown.subject = place === 'dock';
    this.focusOn = draft.to.length + draft.cc.length + draft.bcc.length === 0 ? 'to' : 'text';
    if (draft.rev > 0) this.status = 'saved';
    this.files = new Files(this, call);
    this.protection = new Protection(this, call);
    this.protection.refresh();
  }

  get identity(): Identity | undefined {
    return app.accountById.get(this.draft.account_id)?.identities.find((i) => i.id === this.draft.identity_id);
  }
  get title(): string {
    return this.draft.subject.trim() || { new: t('compose.newMessage'), reply: t('action.reply'), reply_all: t('action.replyToAll'), forward: t('action.forward') }[this.draft.kind];
  }
  /** Something may not be stored yet. */
  get dirty(): boolean {
    return this.#version !== this.#saved;
  }
  /** Something is not stored yet. Compares all of the text, so not for every key. */
  get unsaved(): boolean {
    return this.dirty && !same(this.read(), this.#stored);
  }

  // ── Changes ──

  /**
   * Changes by the user, and those that follow from settings and keys. These are stored as well: the
   * stored draft says whether its text may lie on a server for everybody there to read.
   */
  change(patch: Partial<Draft>): void {
    this.#set(patch.subject === undefined ? patch : { ...patch, subject: oneLine(patch.subject) });
    this.touch();
  }
  #put(patch: Partial<Draft>): void {
    this.#now = { ...this.#now, ...patch };
    this.draft = this.#now;
  }
  #set(patch: Partial<Draft>): void {
    this.#put(patch);
    if (patch.to || patch.cc || patch.bcc) {
      if (this.complaint?.at === 'recipients') this.complaint = null;
      this.protection.refresh();
    }
    if (patch.identity_id !== undefined) this.protection.refresh('identity');
    if (patch.attachments && this.complaint?.at === 'files') this.complaint = null;
    this.settle();
  }
  /** Nothing stands in the way any more as far as keys are concerned. What comes up later is a new matter. */
  settle(): void {
    if (this.complaint?.at === 'keys' && this.protection.objection === null) this.complaint = null;
  }
  /** Something may have changed, usually the text. Called for every key, so it only sets a timer. */
  touch(): void {
    if (this.#waiting === 0) this.#waiting = Date.now();
    this.#version++;
    if (this.status === 'saved') this.status = 'idle';
    this.#schedule();
  }
  #schedule(): void {
    clearTimeout(this.#timer);
    if (this.#ending || this.#running || !this.dirty) return;
    const [pause, latest] = this.conflict ? [UNDECIDED, LONGEST] : [PAUSE, LATEST];
    this.#timer = setTimeout(() => void this.#autosave(), Math.max(0, Math.min(pause, this.#waiting + latest - Date.now())));
  }
  async #autosave(): Promise<void> {
    if (this.#running || this.#ending) return;
    if (this.conflict) this.#keepBoth();
    await this.#store();
  }

  // ── The text ──

  /** Connects the editor. It writes the same text in its own way, and that alone is not a change. */
  mount(view: TextView): () => void {
    this.#view = view;
    this.#settle(view.read());
    return () => {
      if (this.#view !== view) return;
      const html = view.read();
      if (html !== this.#now.html) this.#put({ html });
      this.#view = null;
    };
  }
  #settle(html: string): void {
    const beginning = this.#start.html === this.#now.html;
    if (!this.dirty) this.#stored = { ...this.#stored, html };
    this.#put({ html });
    if (beginning) this.#start = { ...this.#start, html };
    for (const cid of usedPictures(html)) this.pictures.add(cid);
  }
  /** The original as it was before it became part of the text. */
  #original: string | null = null;
  /** The original is in the text now, where it can be changed. */
  takeQuote(): void {
    this.#original = this.draft.quote_html;
    // Together with the text it is in now. In between, it would look as if the original was gone.
    this.read();
    this.change({ quote_html: null });
  }
  /** Undo has taken the original out of the text again, or redo has put it back. It must not be lost, and not be there twice. */
  quoteMoved(there: boolean): void {
    if (this.#original === null) return;
    this.read();
    if (!there && this.draft.quote_html === null) this.change({ quote_html: this.#original });
    else if (there && this.draft.quote_html !== null) this.change({ quote_html: null });
  }
  /** The complete message, with everything typed so far. */
  read(): Draft {
    const html = this.#view?.read() ?? this.#now.html;
    if (html !== this.#now.html) this.#put({ html });
    return this.#now;
  }
  /** Remembers where the cursor is, for the window that shows the text next. Too late once this one is gone. */
  hold(): Draft {
    this.caret = this.#view?.caret() ?? this.caret;
    return this.read();
  }
  /** What is still being typed next to the recipients becomes one of them. */
  commit(): void {
    for (const commit of this.commits) commit();
  }
  focusText(): void {
    this.#view?.focus();
  }
  sign(old: string, next: string, sure = false): boolean {
    return this.#view?.sign(old, next, sure) ?? true;
  }
  /** There is nothing here but what the message began with. */
  get untouched(): boolean {
    const now = this.read();
    return same({ ...now, encrypt: false, sign: false, scheme: 'open_pgp' }, { ...this.#start, encrypt: false, sign: false, scheme: 'open_pgp' });
  }

  // ── Storing ──

  /** `whole`: also a message that nobody has written anything into yet. */
  #store(whole = false): Promise<boolean> {
    return (this.#running = this.#save(whole).finally(() => (this.#running = null)).then((stored) => {
      // What was typed while it was on its way, or the time the user has to decide between two versions.
      if (stored || this.conflict) this.#schedule();
      return stored;
    }));
  }
  async #save(whole: boolean): Promise<boolean> {
    clearTimeout(this.#timer);
    const version = this.#version;
    const force = this.#mine;
    const draft = this.read();
    this.#waiting = 0;
    if (!force && !whole && (same(draft, this.#stored) || (draft.rev === 0 && this.untouched))) {
      this.#saved = version;
      this.failure = null;
      this.status = draft.rev > 0 ? 'saved' : 'idle';
      return true;
    }
    this.status = 'saving';
    try {
      const r = await this.#call('drafts.save', { draft, force });
      const now = { id: r.draft_id, rev: r.rev, thread_id: r.thread_id, updated_at: r.saved_at, on_server: r.on_server };
      this.#mine = false;
      this.#stored = { ...draft, ...now };
      this.#put(now);
      this.#saved = version;
      this.#failures = 0;
      this.failure = null;
      this.status = this.dirty ? 'idle' : 'saved';
      if (this.dirty && this.#waiting === 0) this.#waiting = Date.now();
      return true;
    } catch (e) {
      const error = RpcError.from(e);
      if (error.kind === 'conflict' && !force) {
        this.#dispute(await this.#fate());
        this.status = 'idle';
      } else {
        this.failure = error;
        this.status = 'failed';
        if (!this.#ending) this.#timer = setTimeout(() => void this.#autosave(), RETRY[Math.min(this.#failures++, RETRY.length - 1)]);
      }
      return false;
    }
  }
  /**
   * Stores everything typed so far. Resolves with whether it is all safe. With `both` there is no time
   * for questions: where another version is in the way, both are kept.
   */
  async flush(both = false): Promise<boolean> {
    for (;;) {
      if (this.#running) await this.#running;
      // Handed over or thrown away, and whoever took it has all of it.
      else if (this.#ending) return true;
      else if (this.conflict) {
        if (!both) return false;
        // What was changed here was taken back since, and the other version is safe.
        if (this.conflict === 'changed' && !this.unsaved) return true;
        this.#keepBoth();
      } else if (!this.dirty) return true;
      else if (!(await this.#store()) && this.conflict === null) return false;
    }
  }
  /** Tries again at once, after it failed. */
  retry(): void {
    this.#version++;
    void this.flush();
  }

  // ── Other devices ──

  #dispute(about: 'changed' | 'gone'): void {
    this.conflict = about;
    this.kept = null;
    this.#waiting = Date.now();
    this.#schedule();
  }
  /** Of two versions, this one. The engine keeps the other as a draft of its own. */
  #prefer(): void {
    this.conflict = null;
    this.#mine = true;
    this.#version++;
  }
  #keepBoth(): void {
    this.kept = this.conflict;
    this.#prefer();
  }
  async #fate(): Promise<'changed' | 'gone'> {
    try {
      await this.#call('drafts.get', { draft_id: this.draft.id });
      return 'changed';
    } catch (e) {
      return RpcError.from(e).kind === 'not_found' ? 'gone' : 'changed';
    }
  }
  /** The stored draft changed or went away. Whether that was us, only `rev` can tell. */
  async changedElsewhere(gone: boolean): Promise<void> {
    const { id } = this.draft;
    for (;;) {
      if (this.#running) await this.#running;
      const { rev } = this.draft;
      // With another number, for example in another account, it was us as well.
      if (this.#ending || this.conflict || this.#mine || rev === 0 || this.draft.id !== id) return;
      if (gone) {
        if (this.unsaved) this.#dispute('gone');
        else this.ongone();
        return;
      }
      let other: Draft;
      // If it cannot be read now, storing the next change will tell.
      try { other = await this.#call('drafts.get', { draft_id: id }); } catch { return; }
      // Something of ours was stored in the meantime, and this answer may be older than that.
      if (this.#running || this.draft.rev !== rev) continue;
      if (this.#ending || this.conflict || this.draft.id !== id) return;
      // Nothing but its copy on the server has come or gone.
      if (other.rev === rev) this.#put({ on_server: other.on_server });
      else if (this.unsaved) this.#dispute('changed');
      else this.#load(other);
      return;
    }
  }
  #load(from: Draft): void {
    const draft = flat(from);
    clearTimeout(this.#timer);
    // Another editor takes over then, and what is in this one must not be handed on to it.
    if (draft.plain_text !== this.#now.plain_text) this.#view = null;
    this.#stored = draft;
    this.#put(draft);
    this.#saved = this.#version;
    this.#waiting = 0;
    this.conflict = null;
    this.failure = null;
    this.#mine = false;
    this.status = 'saved';
    this.protection.reset();
    this.protection.refresh();
    if (this.#view) {
      this.#view.write(draft.html);
      this.#settle(this.#view.read());
      // Writing into the editor looks like typing.
      queueMicrotask(() => { if (same(this.read(), this.#stored)) { this.#saved = this.#version; this.status = 'saved'; clearTimeout(this.#timer); } });
    }
  }
  /** The user prefers what is here. */
  async keepMine(): Promise<void> {
    this.#prefer();
    await (this.#running ?? this.#store());
  }
  /** The user prefers the other version. Resolves with what was here, in case that was a mistake. */
  async takeOther(): Promise<Draft | null> {
    // The answer has been given, so the time for it does not run out any more.
    clearTimeout(this.#timer);
    try {
      const other = await this.#call('drafts.get', { draft_id: this.draft.id });
      // The window was about to close in the meantime, and both versions are safe already.
      if (this.#ending || this.conflict === null) return null;
      const mine = this.read();
      this.#load(other);
      return mine;
    } catch (e) {
      if (this.#ending || this.conflict === null) return null;
      this.#dispute(RpcError.from(e).kind === 'not_found' ? 'gone' : this.conflict);
      if (this.conflict !== 'gone') throw e;
      return null;
    }
  }
  /** Goes on with what was here before. Files are the same in all versions: they count from the moment they are attached. */
  restore(was: Draft): void {
    const { id, rev, thread_id, attachments, updated_at, on_server } = this.read();
    if (was.plain_text !== this.#now.plain_text) this.#view = null;
    this.#put({ ...was, id, rev, thread_id, attachments, updated_at, on_server });
    this.#view?.write(was.html);
    this.protection.reset();
    this.protection.refresh();
    this.touch();
  }

  // ── The end ──

  /** Everything that has to be done before the window may go. Resolves with whether it may. */
  async leave(): Promise<boolean> {
    this.leaving = true;
    this.commit();
    // These have been seen, and are no reason to stay. What goes wrong from now on would go unnoticed.
    const seen = new Set(this.files.failed.map((u) => u.key));
    await this.files.settled();
    if (!this.leaving) return false;
    if (this.files.failed.some((u) => !seen.has(u.key))) {
      this.complaint = { at: 'files', text: this.files.problem };
      return false;
    }
    if (this.#fresh && this.untouched && !this.conflict) {
      if (this.#running) await this.#running;
      this.#ending = true;
      clearTimeout(this.#timer);
      // Stored once and emptied again, or never stored: then the files of a forward are given back. If it cannot be
      // removed, an empty draft stays, which is no loss.
      await this.#call('drafts.discard', { draft_id: this.draft.id }).catch(() => {});
      return true;
    }
    await this.files.tidy();
    if (!(await this.flush())) return false;
    // Whether it can be encrypted may turn out only now, and decides about where its text may lie.
    await this.protection.settled();
    const stored = await this.flush();
    // Unless it was called off meanwhile.
    return stored && this.leaving;
  }
  /** Wanted again while it is still being stored. Too late if there was nothing in it to store. */
  back(): boolean {
    if (!this.#ending) this.leaving = false;
    return !this.leaving;
  }
  /** Goes on writing while it is still waiting for its files. */
  stop(): void {
    if (this.files.busy === 0) return;
    this.sending = false;
    this.departure?.end();
    this.departure = null;
  }
  /** Nobody waits for its files any more, and it is not sent without them. */
  giveUp(): void {
    this.stop();
    for (const u of this.files.uploads) if (u.error === null) this.files.dismiss(u.key);
  }
  /** The store is locked. Nothing of this may try to get into it later. */
  drop(): void {
    this.#ending = true;
    clearTimeout(this.#timer);
  }
  /**
   * Throws the message away. Resolves with the token that brings it back, or `null` if there was
   * nothing worth bringing back. Text that cannot be stored cannot be brought back either, so
   * whoever calls this has asked the user before.
   */
  async discard(): Promise<number | null> {
    if (this.#running) await this.#running;
    // The other device's version goes as well, and is one of ours when it comes back.
    if (this.adopted && this.draft.rev === 0) this.#prefer();
    // What was typed in the last second has to come back as well.
    if (this.dirty || !this.untouched) await this.flush(true);
    this.#ending = true;
    clearTimeout(this.#timer);
    // Only the other version is stored, and nobody here has seen that one.
    if (this.draft.rev === 0 || this.conflict) return null;
    try {
      return (await this.#call('drafts.discard', { draft_id: this.draft.id })).undo;
    } catch (e) {
      this.#ending = false;
      throw e;
    }
  }
  /**
   * Stores the whole message, stops storing and hands it out, because it is about to be sent. The engine
   * would store it as well. But if it then finds a reason not to send it, its version has a number that
   * nobody here knows, and looks like one of another device.
   */
  async finish(): Promise<Draft | null> {
    if (this.#running) await this.#running;
    if (this.draft.rev === 0 && !this.conflict && !(await this.#store(true))) return null;
    if (!(await this.flush())) return null;
    clearTimeout(this.#timer);
    this.#ending = true;
    return this.hold();
  }
  /** It was not sent after all. */
  resume(error?: RpcError): void {
    this.#ending = false;
    if (error?.kind === 'conflict') void this.#fate().then((fate) => this.#dispute(fate));
    else this.#schedule();
  }

  attached(a: DraftAttachment): void {
    // One that cannot be shown would be invisible in the text, so it is a file like others.
    if (a.content_id !== null && a.preview_url !== null) this.pictures.add(a.content_id);
    this.change({ attachments: [...this.draft.attachments, a] });
  }
}
