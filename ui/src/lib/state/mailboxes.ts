// What can be done to a folder or label: create, rename, colour, hide, empty, delete.
import type { MenuItem } from '$lib/components/Menu.svelte';
import type { Anchor } from '$lib/components/Popover.svelte';
import { rpc, RpcError, type Mailbox, type MailboxKind, type ProviderCaps, type UpdateMailboxReq } from '$lib/ipc/client';
import { plural } from '$lib/util/format';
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
const colors: Record<string, string> = {
  '#2f7d5b': 'Green', '#1f8a8a': 'Teal', '#3a6fb0': 'Blue', '#6a5acd': 'Indigo', '#8e4fb0': 'Purple', '#b4507a': 'Pink',
  '#b8443c': 'Red', '#a8621b': 'Orange', '#8f7a14': 'Mustard', '#5d7d2a': 'Moss', '#5a6b7a': 'Slate', '#7a5c4f': 'Brown',
};
export const labelColors = Object.keys(colors);
/** One that is not ours was set by another program. */
export const colorName = (c: string): string => (c === '' ? 'No colour' : (colors[c.toLowerCase()] ?? 'The present one'));

const guard = async (work: () => Promise<unknown>): Promise<void> => {
  try { await work(); } catch (e) { toasts.error(e); }
};

const word = (kind: MailboxKind) => (kind === 'label' ? 'label' : 'folder');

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
  offerUndo(change(box, { hidden: true }), `${nameOf(box)} is hidden. The settings still list it, under Labels and folders.`, () => change(box, { hidden: false }), `${nameOf(box)} is in the sidebar again`));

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
  const also = below.length ? `${below.length === 1 ? `The ${word(below[0]!.kind)} ${nameOf(below[0]!)}` : `The ${below.length} ${word(box.kind)}s`} inside it will be deleted as well. ` : '';
  const it = below.length ? 'them' : 'it';
  if (all.every(isEmpty)) return `${also}There is no mail in ${it}.`;
  const known = all.every(counted);
  const mail = box.kind === 'label'
    ? `The mail keeps its other places. What is only in ${it} goes to Trash.`
    : `The mail in ${it}${known ? ` (${plural(all.reduce((n, m) => n + m.total, 0), 'conversation')})` : ''} goes to Trash.`;
  return `${also}${mail}${known ? '' : ` How much that is, only the server knows, because ${below.length ? 'not all of it' : 'it'} is ${below.length ? '' : 'not '}kept on this device.`}`;
}

/** Being deleted. All their mail goes to Trash first, which can take minutes, and until then they are still there. */
export const leaving = new SvelteSet<number>();

export async function remove(box: Mailbox): Promise<void> {
  const ok = await dialogs.confirm({ title: `Delete the ${word(box.kind)} ${box.name}?`, text: fate(box), confirm: `Delete ${word(box.kind)}`, danger: true });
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
    toasts.error({ ...e, message: `${box.name} was not deleted. ${e.message}` });
  }
  for (const id of all) leaving.delete(id);
}

/** Every account has a trash and a spam folder. */
export const whose = (box: Mailbox): string => (app.active.length > 1 ? `${nameOf(box)} of ${app.accountById.get(box.account_id)?.name}` : nameOf(box));

export async function empty(box: Mailbox): Promise<void> {
  const ok = await dialogs.confirm({
    title: `Empty ${whose(box)}?`, text: `${counted(box) ? plural(box.total, 'conversation') : 'All mail in it'} will be deleted from the server. This cannot be undone.`, confirm: 'Delete all', danger: true,
  });
  if (!ok) return;
  beyondUndo();
  await guard(async () => {
    await rpc('mailboxes.empty', { mailbox_id: box.id });
    toasts.show(`${whose(box)} is empty`);
  });
}

/** Whether one can be inside of another. Where mail is in folders, a label is only a mark on it. */
export const nests = (caps: ProviderCaps, kind: MailboxKind): boolean => kind === 'folder' || caps.multi_mailbox;

export function mailboxMenu(box: Mailbox, anchor: Anchor): MenuItem[] {
  if (leaving.has(box.id)) return [{ label: 'Being deleted', hint: 'Its mail is on its way to Trash', icon: 'trash', disabled: true, run: () => {} }];
  const account = app.accountById.get(box.account_id);
  const caps = account?.caps;
  const items: MenuItem[] = [
    { label: 'Mark all as read', icon: 'read', disabled: box.unread === 0, run: () => void act({ type: 'mark_read' }, everythingIn({ type: 'mailbox', mailbox_id: box.id })) },
  ];
  if (box.role === 'trash' || box.role === 'junk') {
    items.push({ label: `Empty ${nameOf(box)}`, icon: 'trash', danger: true, disabled: isEmpty(box), run: () => void empty(box) });
  }
  if (!box.role) {
    items.push('separator');
    items.push({ label: 'Edit', icon: 'edit', run: () => void editMailbox(box) });
    items.push({ label: 'Colour', icon: 'palette', run: () => floating.openPicker({ kind: 'color', anchor, value: box.color, onpick: (color) => void update(box, { color: color ?? '' }) }) });
    if (caps?.create_mailboxes && nests(caps, box.kind)) items.push({ label: box.kind === 'label' ? 'New label inside' : 'New folder inside', icon: 'plus', run: () => void createMailbox(box.account_id, box.kind, box) });
    items.push({ label: 'Hide from the sidebar', icon: 'eyeoff', run: () => void hide(box) });
    if (box.kind === 'folder') items.push({ label: 'Keep on this device', icon: 'monitor', checked: box.synced, run: () => void update(box, { synced: !box.synced }) });
  }
  if (account && box.selectable) {
    items.push('separator', { label: 'Export', icon: 'download', disabled: exporting.running !== null, run: () => void exporting.start(account, box) });
    if (importing.takes(account, box)) items.push({ label: 'Import mail', icon: 'upload', disabled: importing.running !== null, run: () => void importing.into(box) });
  }
  if (!box.role) {
    if (box.can_delete) items.push('separator', { label: 'Delete', icon: 'trash', danger: true, run: () => void remove(box) });
  }
  return items;
}
