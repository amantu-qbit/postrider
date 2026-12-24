// The messages being written: which are open, where, and how each of them ends. The editor itself is
// loaded when the first one is opened.
import { t } from '$lib/i18n/i18n.svelte';
import { rpc, type Draft } from '$lib/ipc/client';
import { tick } from 'svelte';
import { startDraft } from './answering';
import { arrange } from '$lib/util/dock';
import { sentences } from '$lib/util/format';
import { sentence } from '$lib/util/signin';
import { app, composeRequests, type ComposeSource, type Ending } from './app.svelte';
import { conversation } from './conversation.svelte';
import { OpenDraft, type Place, type WindowState } from './draft.svelte';
import { foreignDrafts } from './foreign';
import { router } from './router.svelte';
import { dialogs, toasts } from './ui.svelte';
import { begin } from './undo';

export type { OpenDraft } from './draft.svelte';
/** The window for a message, with the editor in it. Loaded once, before or when it is needed. */
export const loadComposer = () => import('$lib/components/Composer.svelte');
/** How a message was being written, for bringing it back the same way. */
export interface Setting { place: Place; window: WindowState; shown: OpenDraft['shown']; caret: number[] | null }

/**
 * What was open when the store was locked, in the storage of the page, because the page loads anew then.
 * Only which, for nothing of a message may outlast that.
 */
interface Before { draft_id: number; place: Place; window: WindowState; current: boolean }
const BEFORE = 'postrider.open';
/** Until a message is handed over, or needs the user. */
async function handedOver(c: OpenDraft): Promise<void> {
  for (let seen; seen !== c.handover;) await (seen = c.handover);
}

class Composers {
  open = $state.raw<OpenDraft[]>([]);
  /** The one that has the keyboard, or had it last. Commands are about this one. */
  current = $state.raw<OpenDraft | null>(null);
  /** Messages that were asked for and are not there yet. Until then, keys must not act on the mail behind them. */
  opening = 0;
  /** Width of the screen. The dock keeps it up to date. */
  width = $state(1280);

  readonly docked = $derived(this.open.filter((c) => c.place === 'dock' && !c.leaving));
  /** One of them fills the screen, and everything else has to wait. */
  readonly modal = $derived(this.docked.some((c) => c.window === 'maximised'));
  readonly layout = $derived.by(() => {
    const normal = this.docked.filter((c) => c.window === 'normal').length;
    return arrange(this.width, normal, this.docked.filter((c) => c.window === 'minimised').length);
  });
  /** One of them has something that would be lost or left undone if the store was locked now. */
  readonly pending = $derived(this.open.some((c) => c.failure !== null || c.conflict !== null || c.sending || c.files.busy > 0));
  /** From the one used last to the one used longest ago. */
  #used: OpenDraft[] = [];
  /** What was asked for and is not there yet. Pressing a button or a key twice does not mean two messages. */
  readonly #requests = new Map<string, Promise<void>>();
  /** The window closes or the store locks as soon as this is done. `hurry`: it was asked for once more. */
  #end: { done: Promise<boolean>; hurry: () => void } | null = null;
  constructor() {
    app.on((e) => {
      if (e.type === 'draft_changed') void this.open.find((c) => c.draft.id === e.draft_id)?.changedElsewhere(e.gone);
      else if (e.type === 'keys_changed') for (const c of this.open) c.protection.refresh('keys');
      else if (e.type === 'locked') {
        const before = this.open.filter((c) => c.draft.rev > 0 && !c.leaving).map((c): Before => ({ draft_id: c.draft.id, place: c.place, window: c.window, current: c === this.current }));
        try {
          sessionStorage.setItem(BEFORE, JSON.stringify(before));
        } catch { /* Then they are in Drafts and not on the screen again. */ }
        for (const c of this.open) c.drop();
        this.open = [];
        this.current = null;
        this.#used = [];
      }
    });
    if (typeof window === 'undefined') return;
    // The window can go away without asking. What was typed since the last save goes out with it.
    const save = (both: boolean) => { for (const c of this.open) if (c.dirty) void c.flush(both); };
    window.addEventListener('pagehide', () => { for (const c of this.open) c.commit(); save(true); });
    // Whoever only looks something up in another program comes back to a half-written address.
    document.addEventListener('visibilitychange', () => { if (document.hidden) save(false); });
  }

  // ── Opening ──

  start(from: ComposeSource, place: Place = 'dock'): Promise<void> {
    const key = JSON.stringify([from, place]);
    const request = this.#requests.get(key) ?? this.#start(from, place, key).finally(() => this.#requests.delete(key));
    this.#requests.set(key, request);
    return request;
  }
  async #start(from: ComposeSource, place: Place, origin: string): Promise<void> {
    if (from.type === 'draft') {
      const here = this.open.find((c) => c.draft.id === from.draft_id);
      // Closed a moment ago and still being stored. It stays, in the place where it is wanted now.
      if (here?.leaving && here.back()) here.place = place;
      if (here && !here.leaving) return this.bring(here);
    }
    // Pressing the key twice does not mean two answers.
    if (from.type === 'reply' || from.type === 'forward') {
      const kind = from.type === 'reply' ? (from.all ? 'reply_all' : 'reply') : 'forward';
      const same = this.open.find((c) => !c.leaving && c.draft.related === from.message_id && c.draft.kind === kind && c.place === place);
      if (same) return this.bring(same);
    }
    // The same link once more, before anything was written. A draft of another device can only be continued once.
    const theirs = from.type === 'foreign' || from.type === 'continue';
    const twin = from.type !== 'blank' && this.open.find((c) => c.origin === origin && !c.leaving && (theirs || c.untouched));
    if (twin) return this.bring(twin);
    const { thread } = router;
    this.opening++;
    try {
      const draft = await this.#fetch(from);
      if (!draft) return router.openThread((from as { thread_id: number }).thread_id);
      // An answer nobody has put anything into gives way to the other kind of answer.
      if (place === 'thread') for (const c of this.open) if (c.place === 'thread' && c.draft.related === draft.related && c.draft.rev === 0 && c.files.uploads.length === 0 && c.untouched) this.remove(c);
      await loadComposer();
      // Whoever has gone on to another conversation in the meantime would not see an answer below this one.
      const below = draft.thread_id === null ? router.thread === thread : draft.thread_id === router.thread || (conversation.detail?.messages.some((m) => m.id === draft.related) ?? false);
      this.show(draft, place === 'thread' && !(router.thread !== null && below) ? 'dock' : place, { origin, adopted: theirs });
      await tick();
    } catch (e) {
      toasts.error(e);
    } finally {
      this.opening--;
    }
  }
  /** A message once more for those who did not get it, because something is wrong with their addresses. */
  async readdress(message_id: number, refused: readonly string[]): Promise<void> {
    const draft = await rpc('compose.start', { from: { type: 'edit_as_new', message_id } });
    await loadComposer();
    const all = [...draft.to, ...draft.cc, ...draft.bcc];
    const to = refused.map((email) => all.find((a) => a.email.toLowerCase() === email.toLowerCase()) ?? { name: null, email });
    this.show({ ...draft, to, cc: [], bcc: [] });
    this.open.at(-1)!.focusOn = 'to';
  }
  /** `null` if there is no draft in that conversation any more. */
  async #fetch(from: ComposeSource): Promise<Draft | null> {
    if (from.type === 'draft') return rpc('drafts.get', { draft_id: from.draft_id });
    if (from.type !== 'foreign') return startDraft(from);
    const message_id = (await foreignDrafts([from.thread_id])).at(-1);
    return message_id === undefined ? null : rpc('compose.start', { from: { type: 'continue', message_id } });
  }
  show(draft: Draft, place: Place = 'dock', was?: Partial<Setting> & { origin?: string; adopted?: boolean }): void {
    if (this.has(draft.id)) return this.focus(draft.id);
    const entry = new OpenDraft(draft, place, was?.window ?? 'normal');
    entry.origin = was?.origin ?? null;
    entry.adopted = was?.adopted ?? false;
    if (was?.shown) entry.shown = { ...was.shown };
    entry.caret = was?.caret ?? null;
    entry.ongone = () => {
      this.remove(entry);
      const drafts = { type: 'role', role: 'drafts', account_id: null, category: null } as const;
      toasts.show(t('compose.theDraftWasContinuedSentOr'), { seconds: 8, action: { label: t('compose.showDrafts'), run: () => router.openView(drafts) } });
    };
    if (entry.window === 'maximised') this.#others(entry);
    this.open = [...this.open, entry];
    this.activate(entry);
    this.fit();
  }
  /** After unlocking: goes on with what was open before, if it is still there. */
  async reopen(): Promise<void> {
    let before: Before[] = [];
    try {
      before = JSON.parse(sessionStorage.getItem(BEFORE) ?? '[]') as Before[];
      sessionStorage.removeItem(BEFORE);
    } catch { /* A page in a frame may not be allowed to store anything. */ }
    let last: number | undefined;
    for (const { draft_id, place, window, current } of before) {
      try {
        const draft = await rpc('drafts.get', { draft_id });
        await loadComposer();
        this.show(draft, place === 'thread' && router.thread !== draft.thread_id ? 'dock' : place, { window });
        if (current) last = draft_id;
      } catch { /* Sent or discarded somewhere else. What is left is in Drafts. */ }
    }
    if (last !== undefined) this.focus(last);
  }
  /** One that is being closed does not count. */
  has(draft_id: number): boolean {
    return this.open.some((o) => o.draft.id === draft_id && !o.leaving);
  }
  /** Brings an open message to the front. */
  focus(draft_id: number): void {
    const entry = this.open.find((o) => o.draft.id === draft_id);
    if (entry) this.bring(entry);
  }
  bring(entry: OpenDraft): void {
    if (!this.open.includes(entry) || (entry.leaving && !entry.back())) return;
    if (entry.window === 'minimised') entry.window = 'normal';
    this.activate(entry);
    this.fit();
    // A window that was folded can only take the keyboard once it is there.
    requestAnimationFrame(() => {
      if (entry.handle) entry.handle.focus();
      // The conversation it belongs to is not on screen any more.
      else if (entry.place === 'thread' && !entry.leaving && this.open.includes(entry)) this.popOut(entry);
    });
  }
  /** It has the keyboard now. */
  activate(entry: OpenDraft): void {
    if (this.current !== entry) this.current = entry;
    if (this.#used[0] !== entry) this.#used = [entry, ...this.#used.filter((c) => c !== entry)];
  }
  /** To the next open message, for the keyboard. */
  next(): void {
    const all = this.open.filter((c) => !c.leaving);
    const to = all[(all.indexOf(this.current!) + 1) % all.length];
    if (to) this.bring(to);
  }

  // ── Windows ──

  /** Folds what there is no room for, starting with the one used longest ago. */
  fit(): void {
    const normal = this.docked.filter((c) => c.window === 'normal').sort((a, b) => this.#used.indexOf(a) - this.#used.indexOf(b));
    for (const c of normal.slice(this.layout.open)) c.window = 'minimised';
  }
  minimise(entry: OpenDraft): void {
    entry.window = 'minimised';
    if (this.current === entry) this.current = this.docked.find((c) => c.window !== 'minimised') ?? null;
  }
  maximise(entry: OpenDraft): void {
    this.#others(entry);
    entry.window = entry.window === 'maximised' ? 'normal' : 'maximised';
    this.activate(entry);
    this.fit();
  }
  /** Only one can fill the screen. */
  #others(entry: OpenDraft): void {
    for (const c of this.open) if (c !== entry && c.window === 'maximised') c.window = 'normal';
  }
  /** Out of the conversation, into a window of its own. */
  popOut(entry: OpenDraft): void {
    // The next window starts with the text and the cursor as they are now.
    entry.hold();
    entry.place = 'dock';
    entry.window = 'normal';
    entry.shown.subject = true;
    this.activate(entry);
    this.fit();
  }

  // ── Closing ──

  /** Stores and closes. The window goes at once, and comes back if something could not be stored. */
  async close(entry: OpenDraft): Promise<boolean> {
    if (entry.leaving) return false;
    if (entry.sending) { this.#aside(entry); return false; }
    if (await entry.leave()) {
      this.remove(entry);
      return true;
    }
    // Unless the user has opened it again in the meantime.
    if (entry.leaving) this.bring(entry);
    return false;
  }
  /** It goes as soon as its files are there. Until then a title bar shows that it is still here. */
  #aside(entry: OpenDraft): void {
    if (entry.files.busy === 0) return;
    if (entry.place === 'thread') this.popOut(entry);
    this.minimise(entry);
  }
  /** The conversation an answer belongs to is not on screen any more. */
  async left(entry: OpenDraft): Promise<void> {
    if (entry.place !== 'thread' || entry.leaving || entry.handle || !this.open.includes(entry)) return;
    if (entry.sending) return this.#aside(entry);
    const stored = await entry.leave();
    // The user has come back in the meantime, and is writing again.
    if (!entry.leaving) return;
    entry.leaving = false;
    if (stored) return this.remove(entry);
    this.popOut(entry);
    this.bring(entry);
  }
  remove(entry: OpenDraft): void {
    this.open = this.open.filter((o) => o !== entry);
    this.#used = this.#used.filter((o) => o !== entry);
    if (this.current === entry) this.current = this.#used.find((c) => !c.leaving && c.window !== 'minimised') ?? null;
  }
  async discard(entry: OpenDraft): Promise<void> {
    entry.stop();
    if (entry.leaving || entry.sending) return;
    const { place, untouched } = entry;
    const other = entry.conflict === 'changed';
    entry.leaving = true;
    const doing = begin();
    try {
      // Only what is stored can be brought back.
      if (!untouched && !(await entry.flush(true))) {
        entry.leaving = false;
        const sure = await dialogs.confirm({ title: t('compose.discardThisMessageForGood'), text: sentences(t('compose.itCouldNotBeStoredSo'), sentence(entry.failure?.message ?? '')), confirm: t('common.discard'), danger: true });
        if (!sure) return;
        entry.leaving = true;
      }
      // Opened again in the meantime.
      if (!entry.leaving) return;
      if (doing.calledOff) return this.bring(entry);
      const { id } = entry.draft;
      const undo = await entry.discard();
      this.remove(entry);
      const text = other ? t('compose.yourVersionIsDiscardedTheOther') : t('compose.draftDiscarded');
      if (undo !== null || other) doing.report(text, [undo], () => toasts.show(t('compose.theDraftIsBack'), { action: { label: t('common.open'), run: () => void this.start({ type: 'draft', draft_id: id }, place) } }));
      else if (!untouched) doing.done(null);
    } catch (e) {
      entry.leaving = false;
      toasts.error(e);
    } finally {
      doing.end();
    }
  }
  /** Something is done to these drafts elsewhere in the window. What was typed last belongs to it. */
  async release(draft_ids: number[]): Promise<number[]> {
    const free = await Promise.all(draft_ids.map(async (id) => {
      const c = this.open.find((o) => o.draft.id === id);
      if (!c) return true;
      c.commit();
      if (c.sending || !(await c.flush(true))) { this.bring(c); return false; }
      c.drop();
      this.remove(c);
      return true;
    }));
    return draft_ids.filter((_, i) => free[i]);
  }
  /** Goes on with the other version. This one is not lost with it. */
  async takeOther(entry: OpenDraft): Promise<void> {
    const doing = begin();
    try {
      const mine = await entry.takeOther();
      if (mine) doing.offer(t('compose.thisIsTheOtherVersionNow'), async () => {
        if (!this.open.includes(entry)) throw new Error('The message is not open any more.');
        entry.restore(mine);
        this.bring(entry);
      }, t('compose.thisIsYourVersionAgain'));
    } finally {
      doing.end();
    }
  }

  // ── The end of all of them ──

  /**
   * Before the store is locked or the window closes. Resolves with whether that may happen. The window
   * does not wait long by itself, so `stay` tells it when somebody has to be asked, or when this takes
   * longer than the disk.
   */
  flush(before: Ending, stay: () => void = () => {}): Promise<boolean> {
    if (this.#end) {
      // Once more, since nothing seems to happen.
      stay();
      this.#end.hurry();
      return this.#end.done;
    }
    const slow = setTimeout(stay, 1000);
    const end = { hurry: () => {}, done: Promise.resolve(true) };
    this.#end = end;
    end.done = this.#finish(before, stay, end).finally(() => { clearTimeout(slow); this.#end = null; });
    return end.done;
  }
  async #finish(before: Ending, stay: () => void, end: { hurry: () => void }): Promise<boolean> {
    const lock = before === 'lock';
    for (const c of this.open) c.commit();
    // The text first. It is safe then, whatever else there is to wait for.
    await this.#store();
    const seen = new Map(this.open.map((c) => [c, { complaint: c.complaint, failed: new Set(c.files.failed.map((u) => u.key)) }]));
    if (!(await this.#arrival(before, stay, end))) return false;
    await Promise.all(this.open.map(handedOver));
    // It was to be sent, or a file was to be in it, and that has just gone wrong. Nobody would hear of it any more.
    const news = this.open.filter((c) => {
      const was = seen.get(c);
      if (was && c.files.failed.some((u) => !was.failed.has(u.key))) c.complaint ??= { at: 'files', text: c.files.problem };
      return was !== undefined && c.complaint !== null && c.complaint !== was.complaint;
    });
    if (news.length > 0) {
      stay();
      this.bring(news[0]!);
      return false;
    }
    if (await this.#store()) return true;
    stay();
    const why = this.open.find((c) => c.failure)?.failure?.message;
    return dialogs.confirm({
      title: lock ? t('compose.lockAndLoseWhatYouWrote') : t('compose.closeAndLoseWhatYouWrote'),
      text: sentences(t('compose.aMessageCouldNotBeStored'), sentence(why ?? ''), lock ? t('compose.ifYouLockNowWhatYou') : t('compose.ifYouCloseTheWindowNow')),
      confirm: lock ? t('compose.lockAnyway') : t('compose.closeAnyway'), cancel: t('compose.keepWriting'), danger: true,
    });
  }
  /** Everything typed so far. Resolves with whether it is all safe. */
  async #store(): Promise<boolean> {
    return (await Promise.all(this.open.map((c) => c.flush(true)))).every(Boolean);
  }
  /**
   * Files on their way would never arrive, and a message that waits for them would not be sent. Resolves
   * with whether to go on. Whoever does not want to wait asks again, and hears what that means.
   */
  async #arrival(before: Ending, stay: () => void, end: { hurry: () => void }): Promise<boolean> {
    const waiting = this.open.filter((c) => c.files.busy > 0);
    if (waiting.length === 0) return true;
    stay();
    const lock = before === 'lock';
    const files = waiting.reduce((n, c) => n + c.files.busy, 0);
    let call = (_go: boolean) => {};
    const called = new Promise<boolean>((done) => (call = done));
    const note = toasts.show(lock ? t('compose.lockingAsSoonAsCountFiles', { count: files }) : t('compose.closingAsSoonAsCountFiles', { count: files }), { seconds: 0, action: { label: t('common.cancel'), run: () => call(false) } });
    const asked = { question: null as typeof dialogs.current };
    const open = () => asked.question !== null && dialogs.current === asked.question;
    end.hurry = () => {
      if (open()) return;
      const unsent = waiting.filter((c) => c.sending);
      const what = unsent.length === 0 ? t('compose.whatYouWroteIsSavedBut')
        : t('compose.countMessagesAreNotSentThen', { count: unsent.length, title: unsent[0]!.title });
      const answer = dialogs.confirm({ title: lock ? t('compose.lockWithoutTheFiles', { count: files }) : t('compose.closeWithoutTheFiles', { count: files }),
        text: what, confirm: lock ? t('compose.lockAnyway') : t('compose.closeAnyway'), cancel: t('compose.keepWaiting') });
      asked.question = dialogs.current;
      void answer.then((sure) => { if (sure) for (const c of waiting) c.giveUp(); });
    };
    const go = await Promise.race([called, Promise.all(waiting.map((c) => c.files.settled())).then(() => true)]);
    end.hurry = () => {};
    // The question has answered itself.
    if (open()) asked.question?.resolve(null);
    toasts.dismiss(note);
    return go;
  }
}
export const composers = new Composers();
composeRequests.open = (from) => void composers.start(from);
composeRequests.flush = (before, stay) => composers.flush(before, stay);
composeRequests.release = (ids) => composers.release(ids);
