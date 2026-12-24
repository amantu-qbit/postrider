import { expect, it } from 'vitest';
import type { Account, Mailbox } from '$lib/ipc/client';
import { app } from './app.svelte';
import { exists, nameOf, namedPath, pathOf, roleOf, serverPath, tree, viewTitle, type Branch } from './nav';

const box = (id: number, parent_id: number | null, more: Partial<Mailbox> = {}): Mailbox => ({
  id, account_id: 1, name: `F${id}`, role: null, kind: 'folder', parent_id, color: null, total: 0, unread: 0, hidden: false, synced: true, selectable: true, can_rename: true, can_delete: true, ...more,
} as Mailbox);
const flat = (all: Branch[]): Branch[] => all.flatMap((b) => [b, ...flat(b.children)]);

it('shows every folder, however deep it is', () => {
  app.mailboxes = Array.from({ length: 20 }, (_, i) => box(i + 1, i || null));
  const rows = flat(tree(1, 'folder'));
  expect(rows.map((b) => b.depth)).toEqual(Array.from({ length: 20 }, (_, i) => i));
  expect(pathOf(app.mailboxes[2]!)).toBe('F1 / F2 / F3');
});

it('shows what is inside of a hidden folder at the top', () => {
  app.mailboxes = [box(1, null, { hidden: true }), box(2, 1), box(3, 2)];
  expect(flat(tree(1, 'folder')).map((b) => [b.box.id, b.depth])).toEqual([[2, 0], [3, 1]]);
  expect(flat(tree(1, 'folder', true)).map((b) => b.box.id)).toEqual([1, 2, 3]);
});

it('calls standard folders the same everywhere, whatever a server calls them', () => {
  app.mailboxes = [box(1, null, { name: 'INBOX', role: 'inbox' }), box(2, 1, { name: 'Gesendet', role: 'sent' }), box(3, 1, { name: 'Projects' }), box(4, null, { name: 'Sent' })];
  const [inbox, sent, projects, plain] = app.mailboxes as [Mailbox, Mailbox, Mailbox, Mailbox];
  expect([nameOf(inbox), nameOf(sent), nameOf(projects)]).toEqual(['Inbox', 'Sent', 'Projects']);
  expect(viewTitle({ type: 'mailbox', mailbox_id: 1 })).toBe('Inbox');
  // Not everything that is called like one is one.
  expect(nameOf(plain)).toBe('Sent');
  expect(pathOf(projects)).toBe('Inbox / Projects');
  // Where it matters what the server says, and what a search finds.
  expect(serverPath(sent)).toBe('INBOX / Gesendet');
  expect(namedPath(projects)).toBe('"INBOX/Projects"');
});

it('takes a search in the trash for a part of the trash', () => {
  const role = (query: string) => roleOf({ type: 'search', query, account_id: null });
  for (const query of ['in:trash', 'ship in:bin', 'in:TRASH is:unread']) expect(role(query), query).toBe('trash');
  for (const query of ['in:spam', 'in:junk from:kofi']) expect(role(query), query).toBe('junk');
  // It finds other things as well, or something that is only called like that.
  for (const query of ['ship', 'in:anywhere', 'in:trash OR ship', '-in:trash', 'in:"trash"', '"in:trash"', 'in:inbox', 'in:']) expect(role(query), query).toBe(null);
});

it('knows whether what an address leads to is still there', () => {
  app.mailboxes = [box(1, null)];
  app.accounts = [{ id: 1, enabled: true } as Account];
  expect(exists({ type: 'mailbox', mailbox_id: 1 })).toBe(true);
  expect(exists({ type: 'mailbox', mailbox_id: 2 })).toBe(false);
  expect(exists({ type: 'starred', account_id: null })).toBe(true);
  expect(exists({ type: 'starred', account_id: 1 })).toBe(true);
  expect(exists({ type: 'starred', account_id: 2 })).toBe(false);
});
