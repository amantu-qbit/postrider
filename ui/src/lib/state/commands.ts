// Everything that can be done from the keyboard, in one list. The key handler, the command palette
// and the shortcut help all read it, so they cannot disagree. The keys are the ones that many people know from the web.
import { along, t } from '$lib/i18n/i18n.svelte';
import { searchField } from '$lib/components/SearchBox.svelte';
import type { IconName } from '$lib/components/icons.gen';
import { rpc, type Action, type ThreadRow, type View } from '$lib/ipc/client';
import type { Mode } from '$lib/util/calendar';
import { act, currentTarget, removal } from './actions.svelte';
import { app, composeRequests } from './app.svelte';
import { conversation } from './conversation.svelte';
import { cursor } from './cursor.svelte';
import { list } from './list.svelte';
import { calendar } from './calendar-keys.svelte';
import { backToMail, isBin, roleOf, thrown, unsent } from './nav';
import { filed } from './outbox';
import { INBOX, router } from './router.svelte';
import { attempt, floating, selection } from './ui.svelte';
import { undoLast } from './undo';
import { writing } from './writing';
import { zoom } from './zoom.svelte';

/** In the order in which they are listed. */
// i18n: only names, see groupNames.
export const groups = ['Write', 'In a message', 'Conversations', 'Reading', 'Selecting', 'Calendar', 'Go to', 'App'] as const;
export type Group = (typeof groups)[number];
export const groupNames: Record<Group, string> = {
  get Write() { return t('commands.groupWrite'); }, get 'In a message'() { return t('commands.groupInAMessage'); }, get Conversations() { return t('commands.groupConversations'); },
  get Reading() { return t('commands.groupReading'); }, get Selecting() { return t('commands.groupSelecting'); }, get Calendar() { return t('commands.groupCalendar'); }, get 'Go to'() { return t('commands.groupGoTo'); }, get App() { return t('commands.groupApp'); },
};
export interface Command {
  id: string;
  label: string;
  group: Group;
  icon: IconName;
  /** Alternatives. `Mod` is Ctrl or ⌘; a space separates keys pressed one after the other. */
  keys: string[];
  /** Works even where single-key shortcuts are switched off. */
  always?: boolean;
  /**
   * Its keys only count inside a message that is being written, and there they go first. `text`: not in
   * the lines above the text, which know no formats.
   */
  scope?: 'message' | 'text';
  /** Not in the palette, because it makes no sense there. */
  silent?: boolean;
  when?: () => boolean;
  run: () => void;
}

/** There is a list to be seen. */
const inList = () => router.view !== null && (router.thread === null || conversation.beside);
const reading = () => router.thread !== null;
const role = () => roleOf(router.view);
/** There is a conversation to act on. Mail that has not been sent can only be opened or thrown away. */
const target = () => router.view !== null && currentTarget() !== null && (router.thread !== null ? (conversation.detail?.messages.some(filed) ?? true) : unsent(router.view) === null);
const deletable = () => target() || (router.view !== null && router.thread === null && currentTarget() !== null && unsent(router.view) === 'drafts');
/** What lies in Trash or in Spam can only be deleted for good, which is asked first. */
const binned = () => {
  const open = router.thread !== null ? conversation.detail : null;
  return open?.messages.length ? open.messages.every(thrown) : isBin(role());
};
/** The keys that go on from there need something that is open. */
const archivable = () => router.thread !== null && target() && role() !== 'archive';
const doing = (action: Action, quiet = false) => () => void act(action, currentTarget(), { quiet });

/** Where a picker opened by a key appears: at the row, or below its button. In a small window the buttons are behind another one. */
function anchor(kind: string): Element | { x: number; y: number } {
  const button = document.querySelector(`[data-picker-anchor=${kind}]`) ?? document.querySelector('[data-picker-anchor]');
  const row = cursor.key !== null && router.thread === null && !selection.any ? document.getElementById(`thread-${cursor.key}`) : null;
  return row ?? button ?? { x: innerWidth / 2 - 140, y: 120 };
}
const pick = (kind: 'snooze' | 'move' | 'label') => () => {
  const t = currentTarget();
  if (t) floating.openPicker({ kind, anchor: anchor(kind), target: t });
};
const go = (view: View) => () => router.openView(view);
const place = (type: 'starred' | 'snoozed' | 'scheduled' | 'all'): View => ({ type, account_id: null });
const byRole = (r: 'sent' | 'drafts' | 'junk' | 'trash' | 'archive' | 'important'): View => ({ type: 'role', role: r, account_id: null, category: null });
const select = (test: (r: NonNullable<ReturnType<typeof list.row>>) => boolean) => () => selection.set([...list.loadedRows()].filter(test).map((r) => list.key(r)));

/** Open the conversation next to the open one, or move the mark in the list. */
function step(by: 1 | -1): void {
  if (router.thread !== null && !conversation.beside) return conversation.handle?.go(by);
  cursor.move(by);
  if (router.thread !== null && cursor.id !== null) router.openThread(cursor.id, true);
}
function open(): void {
  const row = list.row(cursor.index);
  if (row) openRow(row);
}
/** A conversation that is only a draft continues in the composer, and so does what another device left in Drafts. */
export function openRow(row: Pick<ThreadRow, 'id' | 'draft_id' | 'message_count'>): void {
  cursor.id = row.id;
  if (row.draft_id === null && unsent(router.view) === 'drafts') composeRequests.open({ type: 'foreign', thread_id: row.id });
  else if (row.draft_id !== null && row.message_count === 0) composeRequests.open({ type: 'draft', draft_id: row.draft_id });
  else router.openThread(row.id);
}
function escape(): void {
  if (floating.overlay) floating.overlay = null;
  else if (floating.menu || floating.picker) floating.menu = floating.picker = null;
  else if (selection.any) selection.clear();
  else if (router.thread !== null) router.openThread(null);
  else if (router.view?.type === 'search') router.openView(INBOX);
  else if (router.route.page === 'settings') backToMail();
  else if (router.route.page === 'calendar') calendar.handle?.escape();
  else if (router.view === null) history.back();
}

const inCalendar = () => router.route.page === 'calendar';
const show = (mode: Mode) => () => calendar.handle?.show(mode);

export const commands: Command[] = [
  // They have their keys while the calendar is open, so they go before those of the mail.
  { id: 'event_new', get label() { return t('calendar.newEvent'); }, group: 'Calendar', icon: 'plus', keys: ['c'], when: inCalendar, run: () => calendar.handle?.create() },
  { id: 'calendar_today', get label() { return t('commands.showToday'); }, group: 'Calendar', icon: 'calendar', keys: ['t'], when: inCalendar, run: () => calendar.handle?.today() },
  { id: 'calendar_next', get label() { return t('commands.nextPageOfTheCalendar'); }, group: 'Calendar', icon: 'right', get keys() { return ['n', 'j', along('ArrowRight')]; }, silent: true, when: inCalendar, run: () => calendar.handle?.turn(1) },
  { id: 'calendar_previous', get label() { return t('commands.previousPageOfTheCalendar'); }, group: 'Calendar', icon: 'left', get keys() { return ['p', 'k', along('ArrowLeft')]; }, silent: true, when: inCalendar, run: () => calendar.handle?.turn(-1) },
  { id: 'calendar_day', get label() { return t('commands.showADay'); }, group: 'Calendar', icon: 'calendar', keys: ['d'], when: inCalendar, run: show('day') },
  { id: 'calendar_week', get label() { return t('commands.showAWeek'); }, group: 'Calendar', icon: 'calendar', keys: ['w'], when: inCalendar, run: show('week') },
  { id: 'calendar_month', get label() { return t('commands.showAMonth'); }, group: 'Calendar', icon: 'calendar', keys: ['m'], when: inCalendar, run: show('month') },
  { id: 'calendar_agenda', get label() { return t('commands.showTheAgenda'); }, group: 'Calendar', icon: 'ul', keys: ['a'], when: inCalendar, run: show('agenda') },
  { id: 'calendar_search', get label() { return t('calendar.searchInTheCalendar'); }, group: 'Calendar', icon: 'search', keys: ['s'], when: inCalendar, run: () => calendar.handle?.search() },
  { id: 'calendar_refresh', get label() { return t('commands.checkTheCalendarsForChanges'); }, group: 'Calendar', icon: 'refresh', keys: ['Shift+n', 'F5'], when: inCalendar, run: () => attempt(rpc('calendars.sync_now')) },
  { id: 'compose', get label() { return t('action.compose'); }, group: 'Write', icon: 'compose', keys: ['c'], run: () => composeRequests.open({ type: 'blank', account_id: null }) },
  { id: 'reply', get label() { return t('action.reply'); }, group: 'Write', icon: 'reply', keys: ['r'], when: reading, run: () => conversation.ask((c) => c.reply(app.settings.default_reply_all)) },
  { id: 'reply_all', get label() { return t('action.replyToAll'); }, group: 'Write', icon: 'replyall', keys: ['a'], when: reading, run: () => conversation.ask((c) => c.reply(true)) },
  { id: 'forward', get label() { return t('action.forward'); }, group: 'Write', icon: 'forward', keys: ['f'], when: reading, run: () => conversation.ask((c) => c.forward()) },

  ...writing,

  { id: 'archive', get label() { return t('action.archive'); }, group: 'Conversations', icon: 'archive', keys: ['e'], when: () => target() && role() !== 'archive', run: doing({ type: 'archive' }) },
  { id: 'archive_older', get label() { return t('commands.archiveAndGoToTheNext'); }, group: 'Conversations', icon: 'archive', keys: [']'], silent: true, when: archivable, run: () => void act({ type: 'archive' }, currentTarget(), { go: 1 }) },
  { id: 'archive_newer', get label() { return t('commands.archiveAndGoToThePrevious'); }, group: 'Conversations', icon: 'archive', keys: ['['], silent: true, when: archivable, run: () => void act({ type: 'archive' }, currentTarget(), { go: -1 }) },
  { id: 'remove', get label() { return t('commands.removeFromThisView'); }, group: 'Conversations', icon: 'close', keys: ['y'], when: () => target() && removal() !== null, run: () => { const a = removal(); if (a) void act(a); } },
  { id: 'trash', get label() { return t('common.delete'); }, group: 'Conversations', icon: 'trash', keys: ['#', 'Delete'], when: deletable, run: () => void act({ type: binned() ? 'delete_forever' : 'trash' }) },
  { id: 'delete_forever', get label() { return t('action.deleteForever'); }, group: 'Conversations', icon: 'trash', keys: [], when: () => target() && binned(), run: doing({ type: 'delete_forever' }) },
  { id: 'junk', get label() { return t('action.reportSpam'); }, group: 'Conversations', icon: 'junk', keys: ['!'], when: () => target() && role() !== 'junk', run: doing({ type: 'junk' }) },
  { id: 'not_junk', get label() { return t('action.notSpam'); }, group: 'Conversations', icon: 'restore', keys: [], when: () => target() && role() === 'junk', run: doing({ type: 'not_junk' }) },
  { id: 'to_inbox', get label() { return t('action.moveToInbox'); }, group: 'Conversations', icon: 'inbox', keys: [], when: () => target() && role() !== 'inbox', run: doing({ type: 'move_to_inbox' }) },
  { id: 'snooze', get label() { return t('action.snooze'); }, group: 'Conversations', icon: 'snooze', keys: ['b'], when: target, run: pick('snooze') },
  { id: 'move', get label() { return t('commands.moveTo'); }, group: 'Conversations', icon: 'move', keys: ['v'], when: target, run: pick('move') },
  { id: 'label', get label() { return t('commands.label'); }, group: 'Conversations', icon: 'label', keys: ['l'], when: target, run: pick('label') },
  { id: 'star', get label() { return t('commands.addOrRemoveStar'); }, group: 'Conversations', icon: 'star', keys: ['s'], when: target, run: () => void act({ type: starred() ? 'unstar' : 'star' }, currentTarget(), { quiet: true }) },
  { id: 'mark_read', get label() { return t('action.markAsRead'); }, group: 'Conversations', icon: 'read', keys: ['Shift+i'], when: target, run: doing({ type: 'mark_read' }, true) },
  { id: 'mark_unread', get label() { return t('action.markAsUnread'); }, group: 'Conversations', icon: 'unread', keys: ['Shift+u'], when: target, run: doing({ type: 'mark_unread' }, true) },
  { id: 'important', get label() { return t('action.markAsImportant'); }, group: 'Conversations', icon: 'important', keys: ['+', '='], when: target, run: doing({ type: 'important' }, true) },
  { id: 'not_important', get label() { return t('action.markAsNotImportant'); }, group: 'Conversations', icon: 'important', keys: ['-'], when: target, run: doing({ type: 'not_important' }, true) },
  { id: 'mute', get label() { return t('action.mute'); }, group: 'Conversations', icon: 'mute', keys: ['m'], when: target, run: doing({ type: 'mute' }) },
  { id: 'undo', get label() { return t('commands.undoTheLastAction'); }, group: 'Conversations', icon: 'undo', keys: ['z', 'Mod+z'], run: undoLast },

  { id: 'next', get label() { return t('commands.nextConversation'); }, group: 'Reading', icon: 'down', keys: ['j', 'ArrowDown'], silent: true, always: true, when: () => router.view !== null, run: () => step(1) },
  { id: 'previous', get label() { return t('commands.previousConversation'); }, group: 'Reading', icon: 'up', keys: ['k', 'ArrowUp'], silent: true, always: true, when: () => router.view !== null, run: () => step(-1) },
  { id: 'open', get label() { return t('commands.openConversation'); }, group: 'Reading', icon: 'read', keys: ['o', 'Enter'], silent: true, always: true, when: () => inList() && cursor.id !== null, run: open },
  { id: 'back', get label() { return t('commands.backToTheList'); }, group: 'Reading', icon: 'back', keys: ['u'], silent: true, when: () => router.thread !== null, run: () => router.openThread(null) },
  { id: 'next_message', get label() { return t('commands.nextMessage'); }, group: 'Reading', icon: 'down', keys: ['n'], silent: true, when: reading, run: () => conversation.handle?.step(1) },
  { id: 'previous_message', get label() { return t('commands.previousMessage'); }, group: 'Reading', icon: 'up', keys: ['p'], silent: true, when: reading, run: () => conversation.handle?.step(-1) },
  { id: 'expand', get label() { return t('commands.expandAllMessages'); }, group: 'Reading', icon: 'down', keys: [';'], when: reading, run: () => conversation.handle?.expand(true) },
  { id: 'collapse', get label() { return t('commands.collapseAllMessages'); }, group: 'Reading', icon: 'up', keys: [':'], when: reading, run: () => conversation.handle?.expand(false) },

  { id: 'select', get label() { return t('commands.selectTheConversation'); }, group: 'Selecting', icon: 'check', keys: ['x'], silent: true, when: () => inList() && cursor.key !== null, run: () => { selection.anchor = cursor.index; selection.toggle(cursor.key!); } },
  { id: 'select_all', get label() { return t('commands.selectAll'); }, group: 'Selecting', icon: 'check', keys: ['* a', 'Mod+a'], when: inList, run: select(() => true) },
  { id: 'select_none', get label() { return t('commands.selectNone'); }, group: 'Selecting', icon: 'close', keys: ['* n'], when: () => inList() && selection.any, run: () => selection.clear() },
  { id: 'select_read', get label() { return t('commands.selectRead'); }, group: 'Selecting', icon: 'read', keys: ['* r'], when: inList, run: select((r) => r.unread_count === 0) },
  { id: 'select_unread', get label() { return t('commands.selectUnread'); }, group: 'Selecting', icon: 'unread', keys: ['* u'], when: inList, run: select((r) => r.unread_count > 0) },
  { id: 'select_starred', get label() { return t('commands.selectStarred'); }, group: 'Selecting', icon: 'star', keys: ['* s'], when: inList, run: select((r) => r.starred) },
  { id: 'select_unstarred', get label() { return t('commands.selectNotStarred'); }, group: 'Selecting', icon: 'star', keys: ['* t'], when: inList, run: select((r) => !r.starred) },

  { id: 'go_calendar', get label() { return t('calendar.calendar'); }, group: 'Go to', icon: 'calendar', keys: ['g c'], run: () => router.openCalendar() },
  { id: 'go_inbox', get label() { return t('mailbox.inbox'); }, group: 'Go to', icon: 'inbox', keys: ['g i'], run: go(INBOX) },
  { id: 'go_starred', get label() { return t('mailbox.starred'); }, group: 'Go to', icon: 'star', keys: ['g s'], run: go(place('starred')) },
  { id: 'go_snoozed', get label() { return t('mailbox.snoozed'); }, group: 'Go to', icon: 'snooze', keys: ['g b'], run: go(place('snoozed')) },
  { id: 'go_sent', get label() { return t('mailbox.sent'); }, group: 'Go to', icon: 'sent', keys: ['g t'], run: go(byRole('sent')) },
  { id: 'go_drafts', get label() { return t('mailbox.drafts'); }, group: 'Go to', icon: 'drafts', keys: ['g d'], run: go(byRole('drafts')) },
  { id: 'go_all', get label() { return t('mailbox.allMail'); }, group: 'Go to', icon: 'all', keys: ['g a'], run: go(place('all')) },
  { id: 'go_label', get label() { return t('commands.aLabelOrFolder'); }, group: 'Go to', icon: 'label', keys: ['g l'], run: () => searchField.focus('label:') },
  { id: 'go_scheduled', get label() { return t('mailbox.scheduled'); }, group: 'Go to', icon: 'scheduled', keys: [], run: go(place('scheduled')) },
  { id: 'go_important', get label() { return t('mailbox.important'); }, group: 'Go to', icon: 'important', keys: [], run: go(byRole('important')) },
  { id: 'go_junk', get label() { return t('mailbox.spam'); }, group: 'Go to', icon: 'junk', keys: [], run: go(byRole('junk')) },
  { id: 'go_trash', get label() { return t('mailbox.trash'); }, group: 'Go to', icon: 'trash', keys: [], run: go(byRole('trash')) },

  { id: 'search', get label() { return t('commands.searchMail'); }, group: 'App', icon: 'search', keys: ['/', 'Mod+f'], silent: true, always: true, run: () => searchField.focus() },
  { id: 'palette', get label() { return t('commands.commandPalette'); }, group: 'App', icon: 'zap', keys: ['Mod+k', 'Mod+Shift+p'], silent: true, always: true, run: () => (floating.overlay = 'palette') },
  { id: 'settings', get label() { return t('common.settings'); }, group: 'App', icon: 'settings', keys: ['Mod+,'], always: true, run: () => router.settings() },
  { id: 'add_account', get label() { return t('commands.addAnAccount'); }, group: 'App', icon: 'adduser', keys: [], run: () => router.go({ page: 'add_account' }) },
  { id: 'refresh', get label() { return t('commands.checkForNewMail'); }, group: 'App', icon: 'refresh', keys: ['Shift+n', 'F5'], run: () => attempt(list.sync()) },
  { id: 'dark', get label() { return t('commands.switchBetweenLightAndDark'); }, group: 'App', icon: 'moon', keys: [], run: () => attempt(app.save({ theme: app.dark ? 'light' : 'dark' })) },
  { id: 'zoom_in', get label() { return t('commands.showEverythingLarger'); }, group: 'App', icon: 'textsize', keys: ['Mod+Plus'], when: () => zoom.now !== null, run: () => zoom.step(1) },
  { id: 'zoom_out', get label() { return t('commands.showEverythingSmaller'); }, group: 'App', icon: 'textsize', keys: ['Mod+Minus'], when: () => zoom.now !== null, run: () => zoom.step(-1) },
  { id: 'zoom_usual', get label() { return t('commands.showEverythingInTheUsualSize'); }, group: 'App', icon: 'textsize', keys: ['Mod+0'], when: () => zoom.now !== null, run: () => zoom.step(0) },
  { id: 'lock', get label() { return t('action.lockNow'); }, group: 'App', icon: 'lock', keys: ['Mod+l'], always: true, when: () => app.passphrase, run: () => attempt(app.lock()) },
  { id: 'shortcuts', get label() { return t('action.keyboardShortcuts'); }, group: 'App', icon: 'keyboard', keys: ['?'], always: true, run: () => (floating.overlay = 'shortcuts') },
  { id: 'escape', get label() { return t('commands.clearTheSelectionOrGoBack'); }, group: 'App', icon: 'close', keys: ['Escape'], silent: true, always: true, run: escape },
];

function starred(): boolean {
  const open = conversation.detail;
  if (router.thread !== null && open) return open.starred;
  if (selection.any) return [...list.loadedRows()].filter((r) => selection.has(list.key(r))).every((r) => r.starred);
  return list.row(cursor.index)?.starred ?? false;
}
