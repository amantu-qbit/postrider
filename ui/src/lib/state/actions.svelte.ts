// Doing things to conversations: one place for the wording, undo, and where to go next.
import { engine } from '$lib/i18n/engine';
import { t } from '$lib/i18n/i18n.svelte';
import { rpc, type Action, type ApiError, type Mailbox, type Target, type ThreadRow, type View } from '$lib/ipc/client';
import { fmt } from '$lib/util/format';
import { app, composeRequests } from './app.svelte';
import { conversation } from './conversation.svelte';
import { cursor } from './cursor.svelte';
import { trashForeign } from './foreign';
import { list } from './list.svelte';
import { categoryName, isBin, nameOf, roleOf, thrown, unsent } from './nav';
import { router, sameView } from './router.svelte';
import { dialogs, halfway, selection, toasts } from './ui.svelte';
import { begin, type Undoable } from './undo';

/** What the toast says, or `null` for changes that are visible right where they happen. */
export function describe(action: Action, count: number, name: (id: number) => string | null, thing: 'conversation' | 'message' = 'conversation'): string | null {
  const message = thing === 'message';
  switch (action.type) {
    case 'archive': return message ? t('list.countMessagesArchived', { count }) : t('list.countConversationsArchived', { count });
    case 'move_to_inbox': return message ? t('list.countMessagesMovedToInbox', { count }) : t('list.countConversationsMovedToInbox', { count });
    case 'trash': return message ? t('list.countMessagesMovedToTrash', { count }) : t('list.countConversationsMovedToTrash', { count });
    case 'delete_forever': return message ? t('list.countMessagesDeleted', { count }) : t('list.countConversationsDeleted', { count });
    case 'junk': return message ? t('list.countMessagesReportedAsSpam', { count }) : t('list.countConversationsReportedAsSpam', { count });
    case 'not_junk': return message ? t('list.countMessagesMovedToInboxNot', { count }) : t('list.countConversationsMovedToInboxNot', { count });
    case 'mark_read': return message ? t('list.countMessagesMarkedAsRead', { count }) : t('list.countConversationsMarkedAsRead', { count });
    case 'mark_unread': return message ? t('list.countMessagesMarkedAsUnread', { count }) : t('list.countConversationsMarkedAsUnread', { count });
    case 'move': {
      const place = name(action.mailbox_id);
      if (place === null) return message ? t('list.countMessagesMovedToAFolder', { count }) : t('list.countConversationsMovedToAFolder', { count });
      return message ? t('list.countMessagesMovedToPlace', { count, place }) : t('list.countConversationsMovedToPlace', { count, place });
    }
    case 'add_label': return name(action.mailbox_id) === null ? t('list.labelAdded') : t('list.labelLabelAdded', { label: name(action.mailbox_id) });
    case 'remove_label': return name(action.mailbox_id) === null ? t('list.labelRemoved') : t('list.labelLabelRemoved', { label: name(action.mailbox_id) });
    case 'mute': return message ? t('list.countMessagesMutedNewRepliesStay', { count }) : t('list.countConversationsMutedNewReplies', { count });
    case 'unmute': return message ? t('list.countMessagesUnmuted', { count }) : t('list.countConversationsUnmuted', { count });
    case 'snooze': {
      const date = fmt({ weekday: 'short', month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit' }).format(action.until * 1000);
      return message ? t('list.countMessagesSnoozedUntilDate', { count, date }) : t('list.countConversationsSnoozedUntilDate', { count, date });
    }
    case 'unsnooze': return message ? t('list.countMessagesBackInTheInbox', { count }) : t('list.countConversationsBackInTheInbox', { count });
    case 'set_category': {
      const place = categoryName(action.category);
      if (action.always) return t('list.mailFromTheseSendersGoesTo', { count, place });
      return message ? t('list.countMessagesMovedToPlace', { count, place }) : t('list.countConversationsMovedToPlace', { count, place });
    }
    default: return null;
  }
}

/** The same for whoever takes it back: by then it can be off the screen, and says nothing by itself. */
function done(action: Action, said: string | null): string {
  if (said) return said;
  switch (action.type) {
    case 'star': return t('list.starAdded');
    case 'unstar': return t('list.starRemoved');
    case 'important': return t('list.markedAsImportant');
    case 'not_important': return t('list.markedAsNotImportant');
    default: return t('list.theLastChange');
  }
}


/** What the server refused after it had been shown here. */
export function describeFailure(action: Action, count: number, error: ApiError, name: (id: number) => string | null): string {
  const why = engine(error.message);
  // Another device may have deleted the folder or label, which is why it was not possible.
  const place = 'mailbox_id' in action ? name(action.mailbox_id) : null;
  switch (action.type) {
    case 'archive': case 'mute': return t('list.couldNotArchiveCountConversations', { count, why });
    case 'move_to_inbox': case 'not_junk': return t('list.couldNotMoveCountConversationsTo', { count, why });
    case 'trash': case 'delete_forever': return t('list.couldNotDeleteCountConversations', { count, why });
    case 'junk': return t('list.couldNotMoveCountConversationsTo2', { count, why });
    case 'mark_read': return t('list.couldNotMarkCountConversationsAs', { count, why });
    case 'mark_unread': return t('list.couldNotMarkCountConversationsAs2', { count, why });
    case 'move': return place === null
      ? t('list.couldNotMoveCountConversationsTo3', { count, why })
      : t('list.couldNotMoveCountConversationsTo4', { count, place, why });
    case 'add_label': return place === null ? t('list.couldNotAddTheLabelWhy', { why }) : t('list.couldNotAddTheLabelPlace', { place, why });
    case 'remove_label': return place === null ? t('list.couldNotRemoveTheLabelWhy', { why }) : t('list.couldNotRemoveTheLabelPlace', { place, why });
    case 'star': case 'unstar': return t('list.couldNotChangeTheStarWhy', { why });
    default: return t('list.couldNotChangeCountConversations', { count, why });
  }
}

/** Whether a conversation disappears from the view the action was made in. */
export function leaves(action: Action, view: View): boolean {
  const role = roleOf(view);
  switch (action.type) {
    case 'archive': case 'mute': case 'snooze': return role === 'inbox';
    case 'trash': return role !== 'trash';
    case 'junk': return role !== 'junk';
    case 'delete_forever': return true;
    case 'not_junk': return role === 'junk';
    case 'move_to_inbox': return role === 'trash' || role === 'junk' || role === 'archive';
    case 'move': return role !== null || view.type === 'mailbox';
    case 'unsnooze': return view.type === 'snoozed';
    case 'unstar': return view.type === 'starred';
    case 'not_important': return role === 'important';
    case 'remove_label': return view.type === 'mailbox' && view.mailbox_id === action.mailbox_id;
    // Out of one tab and into another.
    case 'set_category': return view.type === 'role' && view.category !== null && view.category !== action.category;
    default: return false;
  }
}
/**
 * Whether the open conversation is done with after it. As in many web mailers, whoever archives or files something goes on
 * from there, wherever it was opened, also if its row stays where it is.
 */
function closes(action: Action, view: View): boolean {
  return leaves(action, view) || ['archive', 'mute', 'snooze', 'trash', 'junk', 'not_junk', 'move', 'mark_unread'].includes(action.type);
}
/** What takes a conversation out of the view it is seen in, if there is something for that. */
export function removal(view: View | null = shown()): Action | null {
  if (view?.type === 'starred') return { type: 'unstar' };
  if (view?.type === 'snoozed') return { type: 'unsnooze' };
  const role = roleOf(view);
  if (role === 'inbox') return { type: 'archive' };
  if (role === 'important') return { type: 'not_important' };
  if (role === 'trash') return { type: 'move_to_inbox' };
  const box = view?.type === 'mailbox' && role === null ? app.mailboxById.get(view.mailbox_id) : undefined;
  if (!box) return null;
  // Where mail is in one folder at a time, it can only go somewhere else.
  return box.kind === 'label' || app.accountById.get(box.account_id)?.caps.multi_mailbox ? { type: 'remove_label', mailbox_id: box.id } : { type: 'archive' };
}
/** Whether it is in the inbox. A row names the mailboxes it is in besides the one on the screen. */
export const inInbox = (row: ThreadRow, view: View | null = shown()): boolean =>
  roleOf(view) === 'inbox' || row.label_ids.some((id) => app.mailboxById.get(id)?.role === 'inbox');

/** The view the list shows. The address alone does not say which inbox tab is open. */
const shown = (): View | null => (router.view ? (list.view ?? router.view) : null);

export function selectedTarget(): Target | null {
  if (!selection.any) return null;
  // As it was when it was selected. What has come in since is not meant.
  return selection.everything ?? { type: 'threads', ids: [...selection.ids], view: shown() };
}
/** The open conversation as the user knows it. Nobody has decided about what has come since, or was not on the screen yet. */
function opened(id: number, view: View): Target {
  const { detail, unseen } = conversation;
  const known = detail?.id === id ? detail.messages.map((m) => m.id) : [];
  if (known.length === 0) return { type: 'threads', ids: [id], view };
  return { type: 'open', id, view, up_to: Math.min(Math.max(...known), Math.min(...unseen.keys()) - 1) };
}
/** The conversations an action from the toolbar or keyboard is about. */
export function currentTarget(): Target | null {
  const view = shown();
  if (!view) return null;
  if (router.thread !== null) return opened(router.thread, view);
  if (selection.any) return selectedTarget();
  return cursor.id === null ? null : { type: 'threads', ids: [cursor.id], view };
}
const HELD = 'application/x-postrider-threads';
/** Conversations that are being dragged to another place. */
export const dragged = {
  /** What they are stays here, because it can be everything there is in a list. */
  target: null as Target | null,
  from: [] as readonly number[],
  /** `from`: the accounts of those that are known here. */
  start(data: DataTransfer, target: Target, from: readonly number[]): Target {
    data.effectAllowed = 'move';
    data.setData(HELD, 'mail');
    this.from = from;
    return (this.target = target);
  },
  /** Whether this is what hangs on the pointer, and not a file or some text, and can be put there. Mail stays in its account. */
  over(e: DragEvent, account: number | null = null): boolean {
    return (e.dataTransfer?.types.includes(HELD) ?? false) && (account === null || this.from.every((a) => a === account));
  },
  /** Whether the pointer has left a place, and not only gone from its icon to its name. */
  left: (e: DragEvent): boolean => !(e.currentTarget instanceof Node && e.relatedTarget instanceof Node && e.currentTarget.contains(e.relatedTarget)),
};

/** Everything in a view that is not on screen, up to this moment. */
export const everythingIn = (view: View): Target => ({ type: 'everything', view, up_to: Number.MAX_SAFE_INTEGER });

/** In Drafts, deleting means the draft and not the conversation it answers. */
async function discard(ids: readonly number[]): Promise<void> {
  const known = new Map(list.known(new Set(ids)).map((r) => [r.id, r.draft_id]));
  const undo: (number | null)[] = [];
  const doing = begin();
  await each(ids, async (id) => {
    // Its row may have been scrolled past long ago.
    const draft_id = known.has(id) ? known.get(id) : (await rpc('threads.get', { thread_id: id })).drafts.at(-1)?.id;
    if (draft_id) {
      // It could not be stored before, and is in front of the user now.
      if ((await composeRequests.release([draft_id])).length === 0) return;
      undo.push((await rpc('drafts.discard', { draft_id })).undo);
    } else {
      const done = await trashForeign([id]);
      if (done.count > 0) undo.push(done.undo);
    }
    selection.toggle(id, false);
  });
  void list.refresh();
  if (undo.length > 0) doing.report(t('list.countDraftsDiscarded', { count: undo.length }), undo);
  doing.end();
}
/** Does the same to each. What goes wrong with one keeps nobody from the others, and is said once. Returns how often that was. */
export async function each(ids: readonly number[], work: (id: number) => Promise<void>): Promise<number> {
  const failed = (await Promise.allSettled(ids.map(work))).filter((r) => r.status === 'rejected');
  if (failed[0]) toasts.error(failed[0].reason);
  return failed.length;
}

/** What is being done right now. A key that is pressed twice means it once. */
const underway = new Map<string, Undoable>();

/** `go`: to the conversation above or below afterwards, whatever the user has chosen for that. */
export async function act(action: Action, target: Target | null = currentTarget(), options: { quiet?: boolean; go?: 1 | -1 } = {}): Promise<void> {
  if (!target || ('ids' in target && target.ids.length === 0)) return;
  // The sidebar offers things for lists that are not on the screen.
  const view = (target.type === 'messages' ? null : target.view) ?? shown();
  if (!view) return;
  if (unsent(view) !== null && router.thread === null) {
    if (unsent(view) === 'drafts' && target.type === 'threads' && (action.type === 'trash' || action.type === 'delete_forever')) await discard(target.ids);
    return;
  }
  // Whoever does not want to hear of a conversation any more means what comes in it as well.
  if (action.type === 'mute' && target.type === 'open') target = { type: 'threads', ids: [target.id], view };
  // Only what lies in Trash or in Spam can be deleted for good. Where the list does not say that it does, the messages are named.
  const { detail } = conversation;
  const [one, ...more] = threadsOf(target) ?? [];
  if (action.type === 'delete_forever' && !isBin(roleOf(view)) && detail !== null && detail.id === one && more.length === 0) {
    const until = target.type === 'open' ? target.up_to : Infinity;
    target = { type: 'messages', ids: detail.messages.filter((m) => thrown(m) && m.id <= until).map((m) => m.id) };
  }
  const what = JSON.stringify([action, target]);
  // Pressed after the key for undo, it is wanted after all.
  if (underway.has(what)) return underway.get(what)!.keep();

  if (action.type === 'delete_forever') {
    const n = sizeOf(target);
    const ok = await dialogs.confirm({
      title: target.type === 'messages' ? t('list.deleteCountMessagesForever', { count: n }) : t('list.deleteCountConversationsForever', { count: n }),
      text: t('list.thisAlsoRemovesThemFromThe', { count: n }), confirm: t('action.deleteForever'), danger: true,
    });
    if (!ok) return;
  }

  const open = router.thread;
  const closing = open !== null && covers(target, open) && closes(action, view);
  const next = closing && action.type !== 'mark_unread' ? neighbour(open, target, options.go) : null;
  /** What has come into it and is not put away with the rest. */
  const until = target.type === 'open' && ['archive', 'trash', 'junk', 'move'].includes(action.type) ? target.up_to : Infinity;
  const left = detail?.id === open ? detail!.messages.filter((m) => m.id > until && !m.outgoing).length : 0;
  const doing = begin();
  underway.set(what, doing);
  try {
    const { undo, count, error } = await rpc('actions.apply', { target, action });
    /** What is taken back in a moment has not gone anywhere. */
    const gone = !doing.calledOff || undo === null;
    // The user may have gone elsewhere in the meantime.
    if (gone && closing && router.thread === open) router.openThread(next, true);
    // What stays in the view stays selected, for the next action. So does all of it if that has stopped halfway, to try again.
    if (gone && !error && leaves(action, view)) {
      if (selection.everything === target) selection.clear();
      else for (const id of threadsOf(target) ?? []) selection.toggle(id, false);
    }
    // It was like that before. What can be undone is still the last thing that did change something.
    if (count === 0) { if (!options.quiet) toasts.show(action.type === 'trash' ? t('list.thisIsInTrashAlready') : t('list.nothingHasChanged')); }
    else {
      const said = describe(action, target.type === 'messages' ? target.ids.length : count, mailboxName, thing(target));
      const note = said && left > 0 ? t('list.doneCountNewMessagesStayWhere', { count: left, done: said }) : said;
      const same = target;
      // Whoever puts a newsletter into another tab usually means the next one, too.
      const also = action.type === 'set_category' && !action.always
        ? { label: t('list.alwaysForTheseSenders', { count }), run: () => void act({ ...action, always: true }, same) } : undefined;
      doing.report(options.quiet ? null : note, [undo], t('list.undoneWhat', { what: done(action, said) }), also);
    }
    halfway(error);
  } catch (e) {
    toasts.error(e);
  } finally {
    doing.end();
    underway.delete(what);
    void list.refresh();
  }
}
const thing = (target: Target): 'message' | 'conversation' => (target.type === 'messages' ? 'message' : 'conversation');
/** The conversations it names, if it does that. */
export const threadsOf = (target: Target): readonly number[] | null =>
  target.type === 'threads' ? target.ids : target.type === 'open' ? [target.id] : null;
/** How many conversations or messages are meant. */
export const sizeOf = (target: Target): number => (target.type === 'everything' ? list.total : target.type === 'open' ? 1 : target.ids.length);
/** Whether the open conversation is meant as a whole, or as far as it was seen. */
function covers(target: Target, open: number): boolean {
  switch (target.type) {
    case 'threads': case 'open': return threadsOf(target)!.includes(open);
    case 'messages': return conversation.detail?.id === open && conversation.detail.messages.every((m) => target.ids.includes(m.id));
    case 'everything': return list.view !== null && sameView(target.view, list.view) && list.indexOf(open) >= 0;
  }
}

const named = new Map<number, string>();
/** What a mailbox is called, or was when it was last spoken of: that it is gone can be why something failed. */
export function mailboxName(id: number): string | null {
  const box = app.mailboxById.get(id);
  if (box) named.set(id, nameOf(box));
  return named.get(id) ?? null;
}

/** Where to go when the user is done with the open conversation, and with others maybe as well. */
export function neighbour(id: number, leaving?: Target, by: 0 | 1 | -1 = ({ list: 0, older: 1, newer: -1 } as const)[app.settings.after_archive]): number | null {
  const gone = (leaving && threadsOf(leaving)) ?? [id];
  let i = list.indexOf(id);
  if (by === 0 || i < 0 || leaving?.type === 'everything') return null;
  for (let r = list.row((i += by)); r; r = list.row((i += by))) if (!gone.includes(r.id)) return r.id;
  return null;
}

/** Folders and labels of one account. `hidden`: those as well that are not in the sidebar. They are for whoever looks for one by its name, and would be in the way of everybody else. */
export const foldersOf = (account: number, hidden: boolean): Mailbox[] =>
  app.mailboxes.filter((m) => m.account_id === account && m.kind === 'folder' && m.selectable && (hidden || !m.hidden));
/** Where mail of one account can be moved to. Not into Sent or Drafts: these say what a message is, not where it belongs. */
export function placesOf(account: number, hidden: boolean): Mailbox[] {
  // Google and JMAP know no difference between folders and labels: moving to a label is fine there.
  const multi = app.accountById.get(account)?.caps.multi_mailbox ?? false;
  return app.mailboxes.filter((m) => m.account_id === account && m.selectable && (hidden || !m.hidden) && (multi || m.kind === 'folder') && (m.role === null || ['inbox', 'archive', 'junk', 'trash'].includes(m.role)));
}
export const labelsOf = (account: number, hidden: boolean): Mailbox[] =>
  app.mailboxes.filter((m) => m.account_id === account && m.kind === 'label' && !m.role && (hidden || !m.hidden));
