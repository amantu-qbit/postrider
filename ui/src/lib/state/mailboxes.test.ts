import { rpc, type Mailbox } from '$lib/ipc/client';
import type { Stage } from '$lib/ipc/demo/transport';
import { beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { app } from './app.svelte';
import { exporting } from './export.svelte';
import { importing, outcome, suggestedName } from './import.svelte';
import { fate, isEmpty, leaving, mailboxMenu, remove } from './mailboxes';
import { INBOX, router } from './router.svelte';
import { dialogs, toasts } from './ui.svelte';
import { begin, undoLast } from './undo';

let demo: Stage;
const named = (name: string): Mailbox => app.mailboxes.find((m) => m.name === name)!;
const texts = () => toasts.items.map((t) => t.text);
/** The question that is asked, answered with yes. */
async function yes(): Promise<string> {
  await vi.waitFor(() => expect(dialogs.current).not.toBeNull());
  const { text, resolve } = dialogs.current!;
  resolve('');
  return text ?? '';
}
beforeAll(async () => {
  await app.start();
  ({ demo } = window as unknown as { demo: Stage });
});
beforeEach(() => toasts.clear());

describe('what deleting means', () => {
  let some: Mailbox;
  beforeAll(() => { some = named('Contracts'); });
  const box = (id: number, more: Partial<Mailbox>): Mailbox => ({ ...some, id, name: `F${id}`, kind: 'folder', total: 3, ...more });
  const shown = (...all: Mailbox[]) => { app.mailboxes = all; return fate(all[0]!); };

  it('is said with a number where somebody has counted', () => {
    expect(shown(box(1, {}))).toBe('The mail in it (3 conversations) goes to Trash.');
    expect(shown(box(1, {}), box(2, { parent_id: 1, name: 'Old' }))).toBe('The folder Old inside it will be deleted as well. The mail in them (6 conversations) goes to Trash.');
    expect(shown(box(1, { total: 0 }))).toBe('There is no mail in it.');
    // Only a place for other folders.
    expect(shown(box(1, { total: 0, synced: false, selectable: false }))).toBe('There is no mail in it.');
    expect(shown(box(1, { kind: 'label' }))).toBe('The mail keeps its other places. What is only in it goes to Trash.');
  });
  it('is never “no mail” where nobody has counted', () => {
    const unknown = { synced: false, total: 0 };
    expect(isEmpty(box(1, unknown))).toBe(false);
    expect(shown(box(1, unknown))).toBe('The mail in it goes to Trash. How much that is, only the server knows, because it is not kept on this device.');
    for (const inside of [unknown, { total: 0 }]) for (const outside of [unknown, { total: 0 }]) {
      const text = shown(box(1, outside), box(2, { parent_id: 1, ...inside }));
      expect(text.includes('no mail')).toBe(inside !== unknown && outside !== unknown);
      expect(text).not.toMatch(/\d conversation/);
    }
  });
});

describe('deleting', () => {
  beforeEach(async () => { await app.reload(); });

  it('shows what is on its way out, with everything in it, until it is gone', async () => {
    const { account_id } = named('Contracts');
    const make = (name: string, parent_id: number | null) => rpc('mailboxes.create', { account_id, kind: 'folder', name, parent_id, color: null });
    const outer = await make('Cabinet', null);
    const inner = await make('Signed', outer.id);
    await vi.waitFor(() => expect(named('Signed')).toBeDefined());
    router.go({ page: 'mail', view: { type: 'mailbox', mailbox_id: inner.id }, thread: null });
    router.settings('labels');
    demo.hold('mailboxes.delete');
    const done = remove(outer);
    await yes();
    await vi.waitFor(() => expect([...leaving]).toEqual([outer.id, inner.id]));
    expect(mailboxMenu(inner, document.body)).toMatchObject([{ label: 'Being deleted', disabled: true }]);
    // The same again, or a part of it, is not asked of the server twice.
    const again = remove(inner);
    await yes();
    await again;
    expect(demo.calls.filter((c) => c.method === 'mailboxes.delete')).toHaveLength(1);
    // Everything else goes on meanwhile.
    await app.reload();
    expect(named('Signed')).toBeDefined();

    demo.release('mailboxes.delete');
    await done;
    expect(leaving.size).toBe(0);
    expect(named('Cabinet')).toBeUndefined();
    expect(named('Signed')).toBeUndefined();
    // Nothing leads back to it.
    expect(router.mail.view).toEqual(INBOX);
    expect(router.route.page).toBe('settings');
    expect(texts()).toEqual([]);
  });

  it('is not taken back by the key for undo, and neither is what was done before it', async () => {
    const { account_id, kind } = named('Portolano');
    const box = await rpc('mailboxes.create', { account_id, kind, name: 'Soon gone', parent_id: null, color: null });
    await vi.waitFor(() => expect(named('Soon gone')).toBeDefined());
    const before = vi.fn();
    begin().done(before);
    demo.hold('mailboxes.delete');
    const done = remove(box);
    await yes();
    await vi.waitFor(() => expect(leaving.size).toBe(1));
    undoLast();
    expect(texts()).toEqual(['Nothing to undo']);
    // What is done while it goes on can be taken back as ever.
    const after = vi.fn();
    begin().done(after);
    demo.release('mailboxes.delete');
    await done;
    undoLast();
    expect(after).toHaveBeenCalledOnce();
    expect(before).not.toHaveBeenCalled();
  });

  it('says what was not deleted if it fails, which can be minutes later', async () => {
    const box = named('Portolano');
    demo.fail('mailboxes.delete', { kind: 'network', message: 'There is no connection' });
    const done = remove(box);
    await yes();
    await done;
    expect(texts()).toEqual(['Portolano was not deleted. There is no connection']);
    expect(leaving.size).toBe(0);
    expect(named('Portolano')).toBeDefined();
  });
});

describe('export', () => {
  const account = () => app.accounts[1]!;

  it('says how far it is, one at a time, and can be stopped', async () => {
    demo.choose('/home/robin/old mail');
    const done = exporting.start(account(), null);
    await vi.waitFor(() => expect(exporting.running?.total).toBeGreaterThan(0));
    await vi.waitFor(() => expect(exporting.running!.done).toBeGreaterThan(0));
    expect(toasts.items).toMatchObject([{ text: 'Exporting all mail of Tidewater', action: { label: 'Cancel' } }]);
    expect(toasts.items[0]!.progress?.()).toEqual(exporting.running);
    // The second one does not even ask where to.
    await exporting.start(account(), named('Portolano'));
    expect(demo.calls.filter((c) => c.method === 'mailboxes.export')).toHaveLength(1);

    toasts.items[0]!.action!.run();
    expect(exporting.running!.stopping).toBe(true);
    await done;
    expect(exporting.running).toBeNull();
    expect(texts()).toEqual(['Export stopped. Files that were complete have been kept.']);
    expect(toasts.items[0]!.error).toBeFalsy();
  });

  it('stays quiet about its progress once somebody has closed the notice, but not about its end', async () => {
    demo.choose('/home/robin');
    const done = exporting.start(account(), named('Portolano'));
    await vi.waitFor(() => expect(texts()).toEqual(['Exporting Portolano']));
    toasts.clear();
    await vi.waitFor(() => expect(exporting.running!.done).toBeGreaterThan(0));
    expect(texts()).toEqual([]);
    await done;
    expect(texts()).toEqual(['Exported Portolano to Portolano.mbox']);
  });

  it('does nothing without a folder, and says what failed', async () => {
    await exporting.start(account(), null);
    expect(texts()).toEqual([]);
    demo.choose('/readonly');
    demo.fail('mailboxes.export', { kind: 'permission', message: 'This folder cannot be written to' });
    await exporting.start(account(), null);
    expect(texts()).toEqual(['Could not export all mail of Tidewater. This folder cannot be written to']);
    expect(exporting.running).toBeNull();
  });
});

describe('importing mail', () => {
  const said = (imported: number, present: number, refused: number, reason: string | null = null) => outcome({ imported, present, refused, reason }, 'Work').text;
  it('says what came of it', () => {
    expect(said(1, 0, 0)).toBe('1 message imported into Work');
    expect(said(1200, 1, 0)).toBe('1,200 messages imported into Work, 1 was there already');
    expect(said(0, 12, 0)).toBe('All 12 messages are in Work already');
    expect(said(0, 1, 0)).toBe('The message is in Work already');
    expect(said(5, 0, 2, 'One of the messages cannot be read')).toBe('5 messages imported into Work, 2 could not be imported. One of the messages cannot be read');
    expect(said(0, 0, 0)).toBe('There was no mail in it');
    expect(outcome({ imported: 5, present: 0, refused: 1, reason: null }, 'Work').error).toBe(true);
  });

  it('suggests the name the mailbox had', () => {
    expect(suggestedName(['/home/robin/Old mail.mbox'])).toBe('Old mail');
    expect(suggestedName(['C:\\Users\\Robin\\Inbox'])).toBe('Inbox');
    expect(suggestedName(['/Users/robin/Work.mbox/mbox'])).toBe('Work');
    expect(suggestedName(['/a/1.eml', '/a/2.eml'])).toBe('Imported mail');
    expect(suggestedName(['/a/.mbox'])).toBe('Imported mail');
  });

  it('puts them into the folder that was chosen, can be stopped, and goes on where it was', async () => {
    await app.reload();
    const box = named('Portolano');
    demo.choose('/home/robin/old.mbox');
    const done = importing.into(box);
    await vi.waitFor(() => expect(importing.running?.done).toBeGreaterThan(2));
    expect(toasts.items).toMatchObject([{ text: 'Importing into Portolano', action: { label: 'Cancel' } }]);
    toasts.items[0]!.action!.run();
    expect(importing.running!.stopping).toBe(true);
    await done;
    expect(importing.running).toBeNull();
    expect(texts()).toHaveLength(1);
    expect(texts()[0]).toMatch(/^The import was stopped\. \d+ messages have been imported\. Import the same files again to get the rest\.$/);
    toasts.clear();
    demo.choose('/home/robin/old.mbox');
    await importing.into(box);
    expect(texts()[0]).toMatch(/^\d+ messages imported into Portolano, \d+ were there already$/);
  });

  it('is offered where mail can be put', async () => {
    await app.reload();
    const items = (b: Mailbox) => mailboxMenu(b, document.body).flatMap((i) => (typeof i === 'object' && 'label' in i ? [i.label] : []));
    const label = named('Portolano');
    const inbox = app.mailboxes.find((m) => m.role === 'inbox' && m.account_id === label.account_id)!;
    expect(items(inbox)).toEqual(expect.arrayContaining(['Export', 'Import mail']));
    // Here a label is only a mark on mail that is in a folder.
    expect(items(label)).toContain('Export');
    expect(items(label)).not.toContain('Import mail');
    const account = app.accountById.get(label.account_id)!;
    expect(importing.takes({ ...account, caps: { ...account.caps, multi_mailbox: true } }, label)).toBe(true);
  });
});
