// Names, icons and addresses of the places in the sidebar.
import { t } from '$lib/i18n/i18n.svelte';
import type { IconName } from '$lib/components/icons.gen';
import type { Category, Mailbox, MailboxRole, Message, OutboxItem, View } from '$lib/ipc/client';
import { named, parse } from '$lib/util/query';
import { app } from './app.svelte';
import { INBOX, router } from './router.svelte';

export interface Place {
  key: string;
  label: string;
  icon: IconName;
  view: View;
  /** Number shown next to it, and whether it calls for attention. */
  count: number;
  strong: boolean;
  /** Hidden behind "More" unless it is open. */
  minor: boolean;
  /** Mail can be dropped here. */
  role: MailboxRole | null;
}

export const roleNames: Record<MailboxRole, string> = {
  get inbox() { return t('mailbox.inbox'); }, get archive() { return t('mailbox.archive'); }, get drafts() { return t('mailbox.drafts'); }, get sent() { return t('mailbox.sent'); }, get trash() { return t('mailbox.trash'); }, get junk() { return t('mailbox.spam'); }, get all() { return t('mailbox.allMail'); }, get flagged() { return t('mailbox.starred'); }, get important() { return t('mailbox.important'); },
};
/** What a mailbox is called wherever it is mentioned. Servers have names of their own for the standard ones: `INBOX`, `Sent Items`. */
export const nameOf = (box: Mailbox): string => (box.role ? roleNames[box.role] : box.name);
export const roleIcons: Record<MailboxRole, IconName> = {
  inbox: 'inbox', archive: 'archive', drafts: 'drafts', sent: 'sent', trash: 'trash', junk: 'junk', all: 'all', flagged: 'star', important: 'important',
};
export const categories: { id: Category; label: string; icon: IconName }[] = [
  { id: 'primary', get label() { return t('mailbox.primary'); }, icon: 'primary' }, { id: 'social', get label() { return t('mailbox.social'); }, icon: 'social' },
  { id: 'promotions', get label() { return t('mailbox.promotions'); }, icon: 'promotions' }, { id: 'updates', get label() { return t('mailbox.updates'); }, icon: 'updates' },
  { id: 'forums', get label() { return t('mailbox.forums'); }, icon: 'forums' },
];

export const categoryName = (c: string): string => categories.find((x) => x.id === c)?.label ?? c;

const bins = new Map<string, MailboxRole>([['trash', 'trash'], ['bin', 'trash'], ['spam', 'junk'], ['junk', 'junk']]);
/** Whoever searches in Trash or in Spam sees a part of it, and can do there what can be done in all of it. */
const searched = (query: string): MailboxRole | null => (query.includes('in:') ? (bins.get(parse(query).where.toLowerCase()) ?? null) : null);

export const roleOf = (v: View | null): MailboxRole | null =>
  v?.type === 'role' ? v.role : v?.type === 'mailbox' ? (app.mailboxById.get(v.mailbox_id)?.role ?? null) : v?.type === 'search' ? searched(v.query) : null;

export const isBin = (role: MailboxRole | null | undefined): role is 'trash' | 'junk' => role === 'trash' || role === 'junk';
/** Whether a message lies in Trash or in Spam. It may have labels as well. */
export const thrown = (m: Pick<Message, 'mailbox_ids'>): boolean => m.mailbox_ids.some((b) => isBin(app.mailboxById.get(b)?.role));

/** Lists of mail that has not been sent, where other things can be done than elsewhere. */
export function unsent(v: View | null): 'drafts' | 'outbox' | null {
  if (v?.type === 'scheduled' || v?.type === 'outbox') return 'outbox';
  return roleOf(v) === 'drafts' ? 'drafts' : null;
}
/** Mail that needs the user, because it did not reach everybody. */
export const stuck = (o: OutboxItem): boolean => o.state === 'waiting' || o.state === 'failed' || o.state === 'uncertain' || o.rejected.length > 0;
/** Waiting for a time the user chose, rather than for the end of the undo period. */
export const planned = (o: OutboxItem, now = Date.now()): boolean => o.state === 'scheduled' && o.send_at * 1000 > now + 60_000;

/** The standard places, for one account or (with `null`) all of them. */
export function places(account_id: number | null): Place[] {
  const role = (r: MailboxRole, count: number, strong = false, minor = false): Place => ({
    key: r, label: roleNames[r], icon: roleIcons[r], view: { type: 'role', role: r, account_id, category: null }, count, strong, minor, role: r,
  });
  const plain = (type: 'starred' | 'snoozed' | 'scheduled' | 'outbox' | 'all', label: string, icon: IconName, count = 0, minor = false): Place => ({
    key: type, label, icon, view: { type, account_id }, count, strong: false, minor, role: null,
  });
  const has = (r: MailboxRole) => app.mailboxes.some((m) => m.role === r && (account_id === null || m.account_id === account_id));
  const mine = app.outbox.filter((o) => account_id === null || o.account_id === account_id);
  const scheduled = mine.filter((o) => planned(o)).length;
  const lost = mine.filter(stuck).length;
  return [
    role('inbox', app.unread('inbox', account_id), true),
    plain('starred', t('mailbox.starred'), 'star'),
    plain('snoozed', t('mailbox.snoozed'), 'snooze'),
    // Mail that could not be sent must not go unnoticed.
    ...(lost > 0 ? [{ ...plain('outbox', t('mailbox.outbox'), 'outbox', lost), strong: true }] : []),
    role('sent', 0),
    role('drafts', app.total('drafts', account_id)),
    plain('scheduled', t('mailbox.scheduled'), 'scheduled', scheduled, scheduled === 0),
    role('important', 0, false, true),
    ...(has('archive') ? [role('archive', 0, false, true)] : []),
    plain('all', t('mailbox.allMail'), 'all', 0, true),
    role('junk', app.unread('junk', account_id), false, true),
    role('trash', 0, false, true),
  ];
}

export interface Branch { box: Mailbox; children: Branch[]; depth: number }

/** User-made folders and labels of an account as a tree. Folders with a role are among the places. */
export function tree(account_id: number, kind: Mailbox['kind'], hidden = false): Branch[] {
  const own = app.mailboxes.filter((m) => m.account_id === account_id && m.kind === kind && !m.role && (hidden || !m.hidden));
  const ids = new Set(own.map((m) => m.id));
  const byParent = new Map<number | null, Mailbox[]>();
  for (const m of own) {
    const parent = m.parent_id !== null && ids.has(m.parent_id) ? m.parent_id : null;
    byParent.set(parent, [...(byParent.get(parent) ?? []), m]);
  }
  const build = (parent: number | null, depth: number): Branch[] =>
    (byParent.get(parent) ?? []).map((box) => ({ box, depth, children: build(box.id, depth + 1) }));
  return build(null, 0);
}

/** `Projects / Harbour atlas`, for lists where a name alone could mean several. */
export const pathOf = (box: Mailbox): string => path(box, nameOf).join(' / ');
/** The same as the server has it: which of its folders is used for what. */
export const serverPath = (box: Mailbox): string => path(box, (b) => b.name).join(' / ');
/** The same behind `in:` and `label:` in a search. */
export const namedPath = (box: Mailbox): string => named(path(box, (b) => b.name).join('/'));

/** Where a search can look, by the words that stand behind `in:`. */
export const searchPlaces: readonly { value: string; label: string }[] = [
  { value: '', get label() { return t('mailbox.allMail'); } }, { value: 'inbox', get label() { return t('mailbox.inbox'); } }, { value: 'sent', get label() { return t('mailbox.sent'); } }, { value: 'drafts', get label() { return t('mailbox.drafts'); } }, { value: 'archive', get label() { return t('mailbox.archive'); } },
  { value: 'spam', get label() { return t('mailbox.spam'); } }, { value: 'trash', get label() { return t('mailbox.trash'); } }, { value: 'anywhere', get label() { return t('nav.allMailSpamAndTrash'); } },
];
/** The labels and folders among them. By what the search calls them: two accounts can have the same label. */
export const searchBoxes = (account_id: number | null = null): { value: string; label: string }[] =>
  [...new Map(app.mailboxes.filter((m) => !m.role && !m.hidden && (account_id === null || m.account_id === account_id)).map((m) => [namedPath(m), pathOf(m)]))]
    .map(([value, label]) => ({ value, label })).sort((a, b) => a.label.localeCompare(b.label));

function path(box: Mailbox, called: (box: Mailbox) => string): string[] {
  const names = [called(box)];
  // The limit ends a loop that a broken server may report.
  for (let up = box.parent_id; up !== null && names.length < 12; ) {
    const parent = app.mailboxById.get(up);
    if (!parent) break;
    names.unshift(called(parent));
    up = parent.parent_id;
  }
  return names;
}

/** Whether its folder, label or account is still there. */
export const exists = (view: View): boolean =>
  view.type === 'mailbox' ? app.mailboxById.has(view.mailbox_id) : view.account_id === null || app.active.some((a) => a.id === view.account_id);

/** From the settings to the mail that was shown before them, unless it is gone since then. */
export function backToMail(): void {
  router.go(exists(router.mail.view) ? router.mail : { page: 'mail', view: INBOX, thread: null });
}

export function viewTitle(v: View): string {
  switch (v.type) {
    case 'role': return roleNames[v.role];
    case 'mailbox': {
      const box = app.mailboxById.get(v.mailbox_id);
      return box ? nameOf(box) : t('mailbox.folder');
    }
    case 'starred': return t('mailbox.starred');
    case 'snoozed': return t('mailbox.snoozed');
    case 'scheduled': return t('mailbox.scheduled');
    case 'outbox': return t('mailbox.outbox');
    case 'all': return t('mailbox.allMail');
    case 'search': return v.query ? t('nav.searchQuery', { query: v.query }) : t('common.search');
  }
}
