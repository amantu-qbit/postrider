// From "Send" to "Sent": what is checked before, how long it can be taken back, and what is said about
// it later.
import { engine } from '$lib/i18n/engine';
import { t } from '$lib/i18n/i18n.svelte';
import { rpc, RpcError, type OutboxItem, type SendReq, type SendRes } from '$lib/ipc/client';
import { fullDate, sentences } from '$lib/util/format';
import { mentionsAttachment, ownWords } from '$lib/util/mentions';
import { usedPictures } from '$lib/util/pictures';
import { objection } from '$lib/util/recipients';
import { ownText } from '$lib/util/signature';
import { sentence } from '$lib/util/signin';
import { neighbour } from './actions.svelte';
import { app } from './app.svelte';
import { composers, type Setting } from './composer.svelte';
import type { Complaint, OpenDraft } from './draft.svelte';
import { list } from './list.svelte';
import { router } from './router.svelte';
import { dialogs, toasts } from './ui.svelte';
import { offline, trouble } from './outbox';
import { begin, type Undoable } from './undo';

export interface SendOptions { at?: number | null; archive?: boolean }

/**
 * Messages sent from this window: how they were being written, the toast that is about them, the
 * conversation that was archived with them and left, and what the key for undo knows of them.
 */
const sent = new Map<number, Setting & { toast: number; left: number | null; departure: Undoable }>();
/** Calls of `compose.send` without an answer. The engine tells everybody what it does with a message before it answers, so there may be news of one nobody knows here yet. */
let handing = 0;
const early = new Map<number, OutboxItem>();

function complain(entry: OpenDraft, complaint: Complaint): false {
  entry.complaint = complaint;
  composers.bring(entry);
  return false;
}

/** There is somebody it can go to, and somebody it comes from. */
function addressed(entry: OpenDraft): boolean {
  const { to, cc, bcc } = entry.draft;
  const everyone = [...to, ...cc, ...bcc];
  if (everyone.length === 0) return complain(entry, { at: 'recipients', text: t('compose.addAtLeastOneRecipient') });
  const wrong = everyone.map((a) => objection(a.email)).find((o) => o !== null);
  if (wrong) return complain(entry, { at: 'recipients', text: wrong });
  return entry.identity !== undefined || complain(entry, { at: 'send', text: t('compose.theAccountOfThisMessageIs') });
}
/** What the user may have forgotten. */
async function complete(entry: OpenDraft): Promise<boolean> {
  if (entry.draft.subject.trim() === '' && !(await dialogs.confirm({ title: t('compose.sendWithoutASubject'), text: t('compose.messagesWithoutASubjectAreEasily'), confirm: t('compose.sendWithoutSubject'), cancel: t('common.back') }))) {
    entry.shown.subject = true;
    entry.focusOn = 'subject';
    composers.bring(entry);
    return false;
  }
  const { html } = entry.read();
  if (app.settings.attachment_reminder && entry.files.listed.length === 0 && entry.files.uploads.length === 0 && mentionsAttachment(ownWords(html)) && usedPictures(ownText(html)).size === 0) {
    if (!(await dialogs.confirm({ title: t('compose.didYouForgetTheFile'), text: t('compose.yourMessageSpeaksOfAnAttachment'), confirm: t('compose.sendWithoutFile'), cancel: t('common.back') }))) { composers.bring(entry); return false; }
  }
  return true;
}

async function protectedAsPromised(entry: OpenDraft): Promise<boolean> {
  // What it depends on includes the text.
  entry.read();
  await entry.protection.look();
  return entry.protection.objection === null || complain(entry, { at: 'keys' });
}
/** Files that came encrypted do not go out readable by oversight. */
async function readable(entry: OpenDraft): Promise<boolean> {
  if (entry.protection.revealing === null || (await entry.protection.reveal({ confirm: t('compose.sendUnencrypted'), cancel: t('common.back') }))) return true;
  composers.bring(entry);
  return false;
}
/** What goes on by itself until it needs the user. The window does not close in the middle of it. */
function step<T>(entry: OpenDraft, work: Promise<T>): Promise<T> {
  entry.handover = work.then(() => {}, () => {});
  return work;
}

/** Sends the message, or says what is missing. Whatever happens, nothing in it is lost. */
export async function send(entry: OpenDraft, options: SendOptions = {}): Promise<void> {
  // Pressing the key twice must not send it twice. Pressed after the one for undo, it is to go after all.
  if (entry.departure) return entry.departure.keep();
  if (entry.leaving) return;
  // What waits for a file only has to be stopped. Everything after that is over in a moment, and can be taken back then.
  const departure = entry.departure = begin(() => { if (entry.files.busy > 0) { entry.stop(); composers.bring(entry); } });
  /** Neither stopped nor called off. */
  const on = () => entry.departure === departure && !departure.calledOff && !entry.leaving;
  try {
    entry.commit();
    entry.complaint = null;
    entry.protection.refuse(null);
    if (entry.asking.size > 0) await step(entry, Promise.all(entry.asking.values()));
    if (!on() || !addressed(entry) || !(await complete(entry)) || !(await step(entry, protectedAsPromised(entry))) || !on() || !(await readable(entry)) || !on()) return;
    await step(entry, handOver(entry, departure, options));
  } finally {
    departure.end();
    if (entry.departure === departure) entry.departure = null;
  }
}

async function handOver(entry: OpenDraft, departure: Undoable, { at = null, archive = false }: SendOptions): Promise<void> {
  entry.sending = true;
  try {
    const waited = entry.files.busy > 0;
    const out = await entry.files.settled();
    // Stopped while the files were on their way, and perhaps begun again.
    if (entry.departure !== departure) return;
    if (entry.files.failed.length > 0) return void complain(entry, { at: 'files', text: entry.files.problem });
    if (waited) {
      // Writing could go on in the meantime, so what was looked at before may be another message now.
      entry.commit();
      if (!addressed(entry) || !(await protectedAsPromised(entry)) || !(await readable(entry))) return;
    }
    // The engine sends what it has, whether it can be seen here or not.
    if (!out || !(await entry.files.tidy())) return void complain(entry, { at: 'files', text: t('compose.notSentAFileYouRemoved') });
    const draft = await entry.finish();
    if (!draft && entry.failure) return void complain(entry, { at: 'send', text: t('compose.notSentAMessageHasTo') });
    if (!draft) return composers.bring(entry);
    if (departure.calledOff) {
      entry.resume();
      return composers.bring(entry);
    }
    const r = await handed({ draft, send_at: at, archive, ...(entry.protection.revealing?.length === 0 ? { reveal_files: true } : {}) });
    const was: Setting = { place: entry.place, window: entry.window === 'minimised' ? 'normal' : entry.window, shown: { ...entry.shown }, caret: entry.caret };
    const from = router.thread;
    composers.remove(entry);
    const until = r.undo_until * 1000;
    const undoable = at !== null || until - Date.now() > 500;
    // Called off in the meantime. It opens again in a moment, so there is nothing to say, and nowhere to go on to.
    const returns = undoable && departure.calledOff;
    const left = archive && !returns && from !== null && from === r.thread_id ? from : null;
    if (left !== null) router.openThread(neighbour(left), true);
    void list.refresh();
    sent.set(r.outbox_id, { ...was, toast: returns ? 0 : announce(r.outbox_id, until, at, undoable), left, departure });
    departure.done(undoable ? () => void takeBack(r.outbox_id) : null);
  } catch (e) {
    const error = RpcError.from(e);
    entry.resume(error);
    if (error.kind === 'conflict') return composers.bring(entry);
    if (error.kind === 'crypto') {
      // The engine may know something about the keys that was not known here, and then there is a way out of it.
      entry.protection.refuse(engine(error.message));
      entry.protection.refresh('keys');
      await entry.protection.look();
      if (entry.protection.objection) return void complain(entry, { at: 'keys' });
    }
    complain(entry, { at: 'send', text: t('compose.notSentWhy', { why: sentence(error.message) }), detail: error.detail, kind: error.kind });
  } finally {
    if (entry.departure === departure) entry.sending = false;
    if (handing === 0) catchUp();
  }
}
async function handed(message: SendReq): Promise<SendRes> {
  handing++;
  try { return await rpc('compose.send', message); } finally { handing--; }
}
/** News that came before the answer that says what they are about. */
function catchUp(): void {
  const items = [...early.values()];
  early.clear();
  for (const item of items) follow(item);
}

function announce(outbox_id: number, until: number, at: number | null, undoable: boolean): number {
  if (!undoable) return toasts.show(t('compose.sending2'), { seconds: 30 });
  const action = { label: t('common.undo'), run: () => void takeBack(outbox_id) };
  if (at !== null) return toasts.show(t('compose.willBeSentOnDate', { date: fullDate(at) }), { action, seconds: 10 });
  // The engine counts in whole seconds and gives away the first one. Nobody has asked for eleven.
  const promised = Date.now() + app.settings.undo_send_secs * 1000;
  // The engine says when it is on its way. The toast waits a little longer than that.
  return toasts.show(t('compose.sending2'), { action, until: Math.min(until, promised), seconds: (until - Date.now()) / 1000 + 5 });
}

/** Messages on their way back. Whoever clicks and presses the key means the same one. */
const returning = new Set<number>();

/**
 * Stops a message and continues writing it, as it was and where it was. One that was not written in
 * this window opens in its conversation if that is on screen.
 */
export async function takeBack(outbox_id: number): Promise<void> {
  if (returning.has(outbox_id)) return;
  returning.add(outbox_id);
  const was = sent.get(outbox_id);
  try {
    const draft = await rpc('outbox.cancel', { outbox_id });
    sent.delete(outbox_id);
    was?.departure.forget();
    if (was) toasts.dismiss(was.toast);
    const place = was?.place ?? (draft.related !== null && router.thread === draft.thread_id ? 'thread' : 'dock');
    const to = place === 'thread' ? draft.thread_id : (was?.left ?? null);
    if (to !== null && router.thread !== to) router.openThread(to, was?.left === to);
    // Nobody has had the message yet, so there is nothing else in its conversation.
    if (place === 'dock' && draft.related === null && router.thread === draft.thread_id) router.openThread(null, true);
    composers.show(draft, place, was);
    void list.refresh();
  } catch (e) {
    const { kind } = RpcError.from(e);
    // It has left, and no key brings it back.
    if (kind === 'conflict' || kind === 'not_found') was?.departure.forget();
    toasts.error(e);
  } finally {
    returning.delete(outbox_id);
  }
}

/** The problem in one line. The conversation says the rest, so here it matters which message it is. */
function headline(o: OutboxItem): string {
  const it = o.subject.trim() ? t('compose.subject', { subject: o.subject.trim() }) : t('compose.aMessage');
  const why = o.error && sentence(o.error.message);
  switch (o.state) {
    case 'waiting': return offline(o) ? t('compose.messageGoesOutAsSoonAs', { message: it }) : sentences(t('compose.messageIsNotSentYet', { message: it }), why);
    // The engine says in its message what stands here already.
    case 'uncertain': return t('compose.messageMayNotHaveBeenSent', { message: it });
    case 'sent': return t('compose.messageWasNotDeliveredToNames', { message: it, names: o.rejected.map((r) => r.email).join(', ') });
    default: return sentences(t('compose.messageWasNotSent', { message: it }), why);
  }
}
/**
 * Problems that were said, by message: waiting ones are tried again and again, and once is enough.
 * `asked`: the user wants it tried now, and hears what comes of it.
 */
const told = new Map<number, { state: OutboxItem['state']; toast: number; asked?: boolean }>();

/** The user is looking at the message, which says it as well. */
export function seen(outbox_id: number): void {
  const it = told.get(outbox_id);
  if (it) toasts.dismiss(it.toast);
}

/** What became of a message, as far as anybody has to know. Failures stay until they are seen or solved. */
function follow(item: OutboxItem): void {
  const was = sent.get(item.id);
  const before = told.get(item.id);
  const wrong = trouble(item);
  if (wrong) {
    if (item.state === 'waiting' && before?.state === 'waiting') {
      // Nothing is wrong with it only until that attempt is over.
      if (item.error === null) before.asked = true;
      if (item.error === null || !before.asked) return;
    }
    const options = { error: wrong.tone === 'danger', seconds: item.state === 'waiting' ? 8 : 0, action: { label: t('common.open'), run: () => router.openThread(item.thread_id) } };
    const old = was ?? before;
    const toast = old ? toasts.replace(old.toast, headline(item), options) : toasts.show(headline(item), options);
    told.set(item.id, { state: item.state, toast });
    was?.departure.forget();
    sent.delete(item.id);
    return;
  }
  if (before && item.state !== 'scheduled') {
    told.delete(item.id);
    if (item.state === 'sent') toasts.replace(before.toast, 'Sent', { seconds: 3 });
    else toasts.dismiss(before.toast);
  }
  if (!was) return;
  if (item.state === 'sending') toasts.replace(was.toast, 'Sending', { seconds: 30 });
  else if (item.state === 'sent') toasts.replace(was.toast, 'Sent', { seconds: 3 });
  else if (item.state === 'cancelled') toasts.dismiss(was.toast);
  if (item.state !== 'scheduled') was.departure.forget();
  if (item.state !== 'scheduled' && item.state !== 'sending') sent.delete(item.id);
}
app.on((e) => {
  if (e.type === 'outbox') {
    if (handing > 0 && !sent.has(e.item.id) && !told.has(e.item.id)) early.set(e.item.id, e.item);
    else follow(e.item);
  } else if (e.type === 'locked') { sent.clear(); told.clear(); early.clear(); }
});
