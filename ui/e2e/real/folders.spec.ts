// Labels and folders: made here and elsewhere, renamed, nested, emptied and deleted, and mail on its way into files and
// back. What a server calls them, and whether it knows labels at all, is no concern of whoever sorts their mail.
import { existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import type { Locator } from '@playwright/test';
import { expect, test, type App } from './app';
import { button, found, listed, marks, pick, toast } from './places';
import { User, type Kind } from './servers';

const sidebar = (app: App) => app.page.getByRole('navigation', { name: 'Mailboxes' });
const place = (app: App, name: string): Locator => sidebar(app).locator('.item').filter({ has: app.page.getByText(name, { exact: true }) }).getByRole('link');
async function choose(app: App, name: string, item: string): Promise<void> {
  await place(app, name).click({ button: 'right' });
  await app.page.getByRole('menuitem', { name: item, exact: true }).click();
}
/** Fills in the window that asks for a name. */
async function call(app: App, name: string, confirm: 'Create' | 'Save'): Promise<void> {
  const dialog = app.page.getByRole('dialog');
  await dialog.getByLabel('Name').fill(name);
  await dialog.getByRole('button', { name: confirm }).click();
  await expect(dialog).toHaveCount(0);
}
/** Where mail can be in several places at once, every folder is a label. */
async function create(app: App, kind: Kind, what: 'label' | 'folder', name: string): Promise<void> {
  await button(app.page, kind === 'stalwart' ? 'New label' : 'New label or folder').click();
  if (kind !== 'stalwart') await app.page.getByRole('menuitem', { name: `New ${what}` }).click();
  await call(app, name, 'Create');
  await expect(place(app, name)).toBeVisible();
}
const look = async (app: App, kind: Kind) => { if (kind === 'minimal') await app.askNow(); };
/** What the servers call a folder that is inside of others. */
const path = (kind: Kind, ...names: string[]) => (kind === 'minimal' ? ['INBOX', ...names] : names).join(kind === 'minimal' ? '.' : '/');
const folders = (user: User) => user.elsewhere((d) => d.folders());

for (const kind of ['full', 'minimal', 'stalwart'] satisfies Kind[]) {
  test.describe(kind, () => {
    const word = kind === 'stalwart' ? 'label' : 'folder';
    test('folders inside of others are renamed and deleted with what is in them', async ({ app }) => {
      const { page } = app;
      const user = new User(kind, 'fold');
      await user.deliver({ subject: 'New sails' });
      await app.add(user);
      await expect(app.row('New sails')).toBeVisible();
      await create(app, kind, 'folder', 'Boats');
      await choose(app, 'Boats', `New ${word} inside`);
      await call(app, 'Repairs', 'Create');
      await expect.poll(() => folders(user)).toEqual(expect.arrayContaining([path(kind, 'Boats'), path(kind, 'Boats', 'Repairs')]));
      // Dragged there with the mouse, it is out of the inbox.
      await app.row('New sails').dragTo(place(app, 'Repairs'));
      await expect(toast(page, 'moved to Repairs')).toBeVisible();
      await expect.poll(() => found(user, path(kind, 'Boats', 'Repairs'))).toEqual(['New sails']);
      expect(await found(user, 'inbox')).toEqual([]);

      await choose(app, 'Boats', 'Edit');
      await call(app, 'Ships & "more" ✓', 'Save');
      await expect(place(app, 'Ships & "more" ✓')).toBeVisible();
      await expect.poll(async () => (await folders(user)).filter((f) => f.endsWith('Repairs')).length).toBe(1);
      const now = (await folders(user)).find((f) => f.endsWith('Repairs'))!;
      expect(now).not.toContain('Boats');
      expect(await found(user, now)).toEqual(['New sails']);
      await place(app, 'Repairs').click();
      await expect.poll(() => listed(page)).toEqual(['New sails']);
      // Out again, to the top, by the window that also knows its name.
      await choose(app, 'Repairs', 'Edit');
      await page.getByRole('dialog').getByLabel('Inside').selectOption('Nothing, at the top');
      await call(app, 'Dry dock', 'Save');
      await expect.poll(() => found(user, path(kind, 'Dry dock'))).toEqual(['New sails']);
      await expect.poll(() => listed(page)).toEqual(['New sails']);

      await choose(app, 'Dry dock', 'Delete');
      await expect(page.getByRole('dialog', { name: `Delete the ${word} Dry dock?` })).toContainText('goes to Trash');
      await page.getByRole('dialog').getByRole('button', { name: `Delete ${word}` }).click();
      await expect(place(app, 'Dry dock')).toHaveCount(0);
      await expect.poll(() => folders(user)).not.toContain(path(kind, 'Dry dock'));
      expect(await found(user, 'trash')).toEqual(['New sails']);
      // What was open is no more, so the inbox is.
      await expect(place(app, 'Inbox')).toHaveAttribute('aria-current', 'page');
    });

    test('a label keeps its mail under another name and in another colour, and leaves it alone when it goes', async ({ app }) => {
      const { page } = app;
      const user = new User(kind, 'fold');
      for (const subject of ['Chart', 'Compass']) await user.deliver({ subject });
      await app.add(user);
      await expect.poll(() => listed(page)).toEqual(['Chart', 'Compass']);
      await create(app, kind, 'label', 'Later');
      await app.row('Chart').getByRole('checkbox', { name: 'Select' }).click();
      await page.keyboard.press('l');
      await page.getByRole('listbox', { name: 'Labels' }).getByRole('option', { name: 'Later' }).click();
      await page.keyboard.press('Escape');
      await expect(app.row('Chart')).toContainText('Later');
      const has = async (subject: string) => (kind === 'stalwart'
        ? (await folders(user)).filter((f) => ['Later', 'Someday'].includes(f)).reduce(async (all, f) => [...await all, ...((await found(user, f)).includes(subject) ? [f] : [])], Promise.resolve([] as string[]))
        : (await marks(user, subject)).filter((m) => ['later', 'someday'].includes(m)).map((m) => m[0]!.toUpperCase() + m.slice(1)));
      await expect.poll(() => has('Chart')).toEqual(['Later']);

      await choose(app, 'Later', 'Edit');
      await page.getByRole('dialog').getByTitle('Red').click();
      await call(app, 'Someday', 'Save');
      await expect(app.row('Chart')).toContainText('Someday');
      await expect(app.row('Chart')).not.toContainText('Later');
      await expect.poll(() => has('Chart')).toEqual(['Someday']);
      await place(app, 'Someday').click();
      await expect.poll(() => listed(page)).toEqual(['Chart']);

      await choose(app, 'Someday', 'Delete');
      await page.getByRole('dialog').getByRole('button', { name: 'Delete label' }).click();
      await expect.poll(() => listed(page)).toEqual(['Chart', 'Compass']);
      await expect(app.row('Chart')).not.toContainText('Someday');
      await expect.poll(() => has('Chart')).toEqual([]);
      expect(await found(user, 'inbox')).toEqual(['Chart', 'Compass']);
    });

    test('a folder that another device makes, renames and deletes', async ({ app }) => {
      const { page } = app;
      const user = new User(kind, 'fold');
      await app.add(user);
      await user.elsewhere(async (d) => {
        await d.create(path(kind, 'Papers'));
        await d.put(path(kind, 'Papers'), { subject: 'Passport' }, new Date());
        await look(app, kind);
        await expect(place(app, 'Papers')).toContainText('1');
        await place(app, 'Papers').click();
        await expect.poll(() => listed(page)).toEqual(['Passport']);
        // `Büro & Co` as servers write it.
        const other = path(kind, 'B&APw-ro &- Co');
        await d.do(`RENAME "${path(kind, 'Papers')}" "${other}"`);
        if (kind !== 'stalwart') await d.do(`SUBSCRIBE "${other}"`);
        await look(app, kind);
        await expect(place(app, 'Büro & Co')).toHaveAttribute('aria-current', 'page');
        await expect(place(app, 'Papers')).toHaveCount(0);
        await expect.poll(() => listed(page)).toEqual(['Passport']);
        // What comes into it is there at once, whether anybody looks at it or not.
        await place(app, 'Inbox').click();
        await d.put(other, { subject: 'Ticket' }, new Date());
        await look(app, kind);
        await expect(place(app, 'Büro & Co')).toContainText('2');
        await place(app, 'Büro & Co').click();
        await expect.poll(() => listed(page)).toEqual(['Passport', 'Ticket']);
        await d.do(`DELETE "${other}"`);
        await look(app, kind);
        await expect(place(app, 'Büro & Co')).toHaveCount(0);
        await expect(place(app, 'Inbox')).toHaveAttribute('aria-current', 'page');
      });
    });

    test('what is in the trash can be deleted for good, one by one and all of it', async ({ app }) => {
      const { page } = app;
      const user = new User(kind, 'fold');
      for (const subject of ['One', 'Two', 'Three']) await user.deliver({ subject });
      await app.add(user);
      await expect.poll(() => listed(page)).toHaveLength(3);
      await page.getByRole('checkbox', { name: 'Select all' }).click();
      await page.keyboard.press('#');
      await expect.poll(() => found(user, 'trash')).toEqual(['One', 'Three', 'Two']);
      await sidebar(app).getByRole('button', { name: 'More' }).click();
      await place(app, 'Trash').click();
      await expect.poll(() => listed(page)).toHaveLength(3);
      await app.row('Two').getByRole('checkbox', { name: 'Select' }).click();
      await page.getByRole('toolbar', { name: 'Conversations' }).getByRole('button', { name: 'Delete forever' }).click();
      await page.getByRole('dialog').getByRole('button', { name: 'Delete forever' }).click();
      await expect.poll(() => found(user, 'trash')).toEqual(['One', 'Three']);
      await button(page, 'Empty Trash now').click();
      await page.getByRole('dialog', { name: /^Empty Trash/ }).getByRole('button', { name: 'Delete all' }).click();
      await expect.poll(() => listed(page)).toEqual([]);
      await expect.poll(() => found(user, 'trash')).toEqual([]);
      expect(await found(user, 'archive')).toEqual([]);
    });

    test('mail from files is put on the server, once, as it was', async ({ app }) => {
      const { page } = app;
      const user = new User(kind, 'fold');
      await app.add(user);
      const old = (n: number, more = '') => `From ines@example.org Thu Jan  5 10:0${n}:00 2017\nFrom: Ines <ines@example.org>\nTo: me@example.org\nSubject: Old letter ${n}\nDate: Thu, 5 Jan 2017 10:0${n}:00 +0000\nMessage-ID: <old${n}@example.org>\n${more}\nThis is number ${n}.\n>From the harbour.\n\n`;
      const [box, single] = [join(app.data, 'Attic.mbox'), join(app.data, 'one.eml')];
      writeFileSync(box, old(1, 'Status: RO\n') + old(2, 'X-Status: F\n') + old(3));
      writeFileSync(single, old(4).replace(/^From .*\n/, '').replace('>From', 'From'));
      const bring = async (...files: string[]) => {
        await pick(page, ...files);
        await button(page, 'Import mail').click();
      };
      await page.evaluate(() => { location.hash = '#/settings/accounts'; });
      await bring(box, single);
      const dialog = page.getByRole('dialog');
      await dialog.getByLabel('Name').fill('Attic');
      await dialog.getByRole('button', { name: 'Import' }).click();
      await expect(toast(page, '4 messages imported into Attic')).toBeVisible();
      await expect.poll(() => found(user, path(kind, 'Attic'))).toEqual([1, 2, 3, 4].map((n) => `Old letter ${n}`));
      expect(await marks(user, 'Old letter 1', path(kind, 'Attic'))).toContain('\\seen');
      expect(await marks(user, 'Old letter 2', path(kind, 'Attic'))).toContain('\\flagged');
      expect(await marks(user, 'Old letter 3', path(kind, 'Attic'))).not.toContain('\\flagged');
      const first = (await user.messages(path(kind, 'Attic'))).find((m) => m.subject === 'Old letter 1')!;
      expect(first.raw).toContain('This is number 1.\r\nFrom the harbour.');
      // The date of the message, not that of today: lists and searches go by it.
      await toast(page, 'imported into Attic').getByRole('button', { name: 'Show' }).click();
      await expect.poll(() => listed(page)).toHaveLength(4);
      await expect(app.row('Old letter 1')).toContainText('05/01/17');

      // Again: everything is there already.
      await place(app, 'Attic').click({ button: 'right' });
      await pick(page, box);
      await page.getByRole('menuitem', { name: 'Import mail' }).click();
      await expect(toast(page, 'All 3 messages are in Attic already')).toBeVisible();
      expect(await found(user, path(kind, 'Attic'))).toHaveLength(4);

      // And out again.
      const out = join(app.data, 'out');
      mkdirSync(out);
      await pick(page, out);
      await choose(app, 'Attic', 'Export');
      await expect(toast(page, 'Exported Attic to')).toBeVisible();
      const [file] = readdirSync(out);
      expect(existsSync(join(out, file!))).toBe(true);
      const text = readFileSync(join(out, file!), 'utf8');
      expect(text.match(/^From /gm)).toHaveLength(4);
      expect(text).toContain('This is number 1.');
      expect(text).toContain('>From the harbour.');
    });
  });
}
