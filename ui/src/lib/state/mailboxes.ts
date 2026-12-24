// What can be done to a folder or label: create, rename, colour, hide, empty, delete.
import { engine } from '$lib/i18n/engine';
import { t } from '$lib/i18n/i18n.svelte';
import type { MenuItem } from '$lib/components/Menu.svelte';
import type { Anchor } from '$lib/components/Popover.svelte';
import { rpc, RpcError, type Mailbox, type MailboxKind, type ProviderCaps, type UpdateMailboxReq } from '$lib/ipc/client';
import { sentences } from '$lib/util/format';
import { SvelteSet } from 'svelte/reactivity';
import { act, everythingIn } from './actions.svelte';
import { app } from './app.svelte';
import { exporting } from './export.svelte';
import { importing } from './import.svelte';
import { nameOf } from './nav';
import { INBOX, router } from './router.svelte';
import { dialogs, floating, toasts, type BoxRequest } from './ui.svelte';
import { beyondUndo, offerUndo } from './undo';

/** Dark enough to read on white, distinct enough to tell apart. The names are for those who do not see them, or cannot tell them apart. */
const colors: Record<string, () => string> = {
  '#2f7d5b': () => t('colour.green'), '#1f8a8a': () => t('colour.teal'), '#3a6fb0': () => t('colour.blue'), '#6a5acd': () => t('colour.indigo'), '#8e4fb0': () => t('colour.purple'), '#b4507a': () => t('colour.pink'),
  '#b8443c': () => t('colour.red'), '#a8621b': () => t('colour.orange'), '#8f7a14': () => t('colour.mustard'), '#5d7d2a': () => t('colour.moss'), '#5a6b7a': () => t('colour.slate'), '#7a5c4f': () => t('colour.brown'),
};
export const labelColors = Object.keys(colors);
/** One that is not ours was set by another program. */
export const colorName = (c: string): string => (c === '' ? t('labels.noColour') : (colors[c.toLowerCase()]?.() ?? t('labels.thePresentOne')));

const guard = async (work: () => Promise<unknown>): Promise<void> => {
  try { await work(); } catch (e) { toasts.error(e); }
};

/** Asks for a name and creates a folder or label. Resolves with it, or `null` if nothing was made. */
export const createMailbox = (account_id: number, kind: MailboxKind, under?: Mailbox, name?: string): Promise<Mailbox | null> =>
  ask(account_id, { kind, under, name });
/** Its name, its colour and where it is. */
export const editMailbox = (box: Mailbox): Promise<Mailbox | null> => ask(box.account_id, { kind: box.kind, box });

function ask(account_id: number, what: Omit<BoxRequest, 'account' | 'ondone'>): Promise<Mailbox | null> {
  const account = app.accountById.get(account_id);
  floating.box?.ondone(null);
  return new Promise((resolve) => {
    if (!account) return resolve(null);
    floating.box = {
      ...what, account,
      ondone: (made) => {
        floating.box = null;
        // It is used at once, and the event that brings it may come later.
        if (made && !app.mailboxById.has(made.id)) app.mailboxes = [...app.mailboxes, made];
        resolve(made);
      },
    };
  });
}

type Change = Partial<Omit<UpdateMailboxReq, 'mailbox_id'>>;
/** Changes only what is given. An empty colour removes it. */
export const change = (box: Mailbox, what: Change): Promise<Mailbox> =>
  rpc('mailboxes.update', { mailbox_id: box.id, name: null, color: null, hidden: null, synced: null, role: null, parent_id: null, ...what });
const update = (box: Mailbox, what: Change) => guard(() => change(box, what));
/** It is gone from where the user has looked for it until now, so this says where it is. */
const hide = (box: Mailbox) => guard(() =>
  offerUndo(change(box, { hidden: true }), t('labels.nameIsHiddenTheSettingsStill', { name: nameOf(box) }), () => change(box, { hidden: false }), t('labels.nameIsInTheSidebarAgain', { name: nameOf(box) })));

/** Everything under it, however deep. */
export function inside(box: Mailbox): Mailbox[] {
  const found = new Set([box.id]);
  for (let before = 0; before < found.size; ) {
    before = found.size;
    for (const m of app.mailboxes) if (m.parent_id !== null && found.has(m.parent_id)) found.add(m.id);
  }
  return app.mailboxes.filter((m) => m.id !== box.id && found.has(m.id));
}

/** Nobody has counted what is not kept on this device: its 0 says nothing. */
const counted = (box: Mailbox): boolean => box.synced || !box.selectable;
export const isEmpty = (box: Mailbox): boolean => counted(box) && box.total === 0;

/** What deleting it means for the mail in it, and in everything under it. */
export function fate(box: Mailbox): string {
  const below = inside(box);
  const all = [box, ...below];
  const count = below.length;
  const also = count === 0 ? null
    : (count === 1 ? below[0]! : box).kind === 'label' ? t('labels.theCountLabelsInsideItWill', { count, name: nameOf(below[0]!) })
    : t('labels.theCountFoldersInsideItWill', { count, name: nameOf(below[0]!) });
  if (all.every(isEmpty)) return sentences(also, count ? t('labels.thereIsNoMailInThem') : t('labels.thereIsNoMailInIt'));
  const known = all.every(counted);
  const mail = box.kind === 'label'
    ? (count ? t('labels.theMailKeepsItsOtherPlaces') : t('labels.theMailKeepsItsOtherPlaces2'))
    : !known ? (count ? t('labels.theMailInThemGoesTo') : t('labels.theMailInItGoesTo'))
    : count ? t('labels.theMailInThemCountConversations', { count: all.reduce((n, m) => n + m.total, 0) })
    : t('labels.theMailInItCountConversations', { count: box.total });
  return sentences(also, mail, known ? null
    : count ? t('labels.howMuchThatIsOnlyThe') : t('labels.howMuchThatIsOnlyThe2'));
}

/** Being deleted. All their mail goes to Trash first, which can take minutes, and until then they are still there. */
export const leaving = new SvelteSet<number>();

export async function remove(box: Mailbox): Promise<void> {
  const ok = await dialogs.confirm(box.kind === 'label'
    ? { title: t('labels.deleteTheLabelName', { name: box.name }), text: fate(box), confirm: t('labels.deleteLabel'), danger: true }
    : { title: t('labels.deleteTheFolderName', { name: box.name }), text: fate(box), confirm: t('labels.deleteFolder'), danger: true });
  const all = [box, ...inside(box)].map((m) => m.id);
  if (!ok || all.some((id) => leaving.has(id))) return;
  for (const id of all) leaving.add(id);
  beyondUndo();
  try {
    await rpc('mailboxes.delete', { mailbox_id: box.id });
    const { view } = router.mail;
    if (view.type === 'mailbox' && all.includes(view.mailbox_id)) {
      const inbox = { page: 'mail', view: INBOX, thread: null } as const;
      // From the settings, the way back leads to what was open before.
      if (router.view) router.go(inbox, true); else router.mail = inbox;
    }
    // The event that says so can be behind the answer.
    app.mailboxes = app.mailboxes.filter((m) => !all.includes(m.id));
  } catch (x) {
    // By then the question may be long ago.
    const e = RpcError.from(x);
    toasts.error({ ...e, message: t('labels.nameWasNotDeletedWhy', { name: box.name, why: engine(e.message) }) });
  }
  for (const id of all) leaving.delete(id);
}

/** Every account has a trash and a spam folder. */
export const whose = (box: Mailbox): string => (app.active.length > 1 ? t('labels.mailboxOfAccount', { mailbox: nameOf(box), account: app.accountById.get(box.account_id)?.name }) : nameOf(box));

export async function empty(box: Mailbox): Promise<void> {
  const ok = await dialogs.confirm({
    title: t('labels.emptyMailbox2', { mailbox: whose(box) }),
    text: counted(box) ? t('labels.countConversationsWillBeDeletedFrom', { count: box.total }) : t('labels.allMailInItWillBe'), confirm: t('labels.deleteAll'), danger: true,
  });
  if (!ok) return;
  beyondUndo();
  await guard(async () => {
    await rpc('mailboxes.empty', { mailbox_id: box.id });
    toasts.show(t('labels.mailboxIsEmpty', { mailbox: whose(box) }));
  });
}

/** Whether one can be inside of another. Where mail is in folders, a label is only a mark on it. */
export const nests = (caps: ProviderCaps, kind: MailboxKind): boolean => kind === 'folder' || caps.multi_mailbox;

export function mailboxMenu(box: Mailbox, anchor: Anchor): MenuItem[] {
  if (leaving.has(box.id)) return [{ label: t('labels.beingDeleted'), hint: t('labels.itsMailIsOnItsWay'), icon: 'trash', disabled: true, run: () => {} }];
  const account = app.accountById.get(box.account_id);
  const caps = account?.caps;
  const items: MenuItem[] = [
    { label: t('action.markAllAsRead'), icon: 'read', disabled: box.unread === 0, run: () => void act({ type: 'mark_read' }, everythingIn({ type: 'mailbox', mailbox_id: box.id })) },
  ];
  if (box.role === 'trash' || box.role === 'junk') {
    items.push({ label: t('labels.emptyMailbox', { mailbox: nameOf(box) }), icon: 'trash', danger: true, disabled: isEmpty(box), run: () => void empty(box) });
  }
  if (!box.role) {
    items.push('separator');
    items.push({ label: t('common.edit'), icon: 'edit', run: () => void editMailbox(box) });
    items.push({ label: t('labels.colour'), icon: 'palette', run: () => floating.openPicker({ kind: 'color', anchor, value: box.color, onpick: (color) => void update(box, { color: color ?? '' }) }) });
    if (caps?.create_mailboxes && nests(caps, box.kind)) items.push({ label: box.kind === 'label' ? t('labels.newLabelInside') : t('labels.newFolderInside'), icon: 'plus', run: () => void createMailbox(box.account_id, box.kind, box) });
    items.push({ label: t('labels.hideFromTheSidebar'), icon: 'eyeoff', run: () => void hide(box) });
    if (box.kind === 'folder') items.push({ label: t('labels.keepOnThisDevice'), icon: 'monitor', checked: box.synced, run: () => void update(box, { synced: !box.synced }) });
  }
  if (account && box.selectable) {
    items.push('separator', { label: t('common.export'), icon: 'download', disabled: exporting.running !== null, run: () => void exporting.start(account, box) });
    if (importing.takes(account, box)) items.push({ label: t('action.importMail'), icon: 'upload', disabled: importing.running !== null, run: () => void importing.into(box) });
  }
  if (!box.role) {
    if (box.can_delete) items.push('separator', { label: t('common.delete'), icon: 'trash', danger: true, run: () => void remove(box) });
  }
  return items;
}
