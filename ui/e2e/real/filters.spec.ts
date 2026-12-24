// Filters: made from a message or by hand, for mail that is here and for mail to come, by the server where it can and
// by this computer where it cannot. Then the out-of-office reply, and people whose mail is not wanted.
import { expect, test, type App } from './app';
import { button, found, listed, marks, toast } from './places';
import { User, type Kind } from './servers';

const SHOP = 'Tide Shop <offers@tide.example>';
const FRIEND = 'Kofi Mensah <kofi@example.org>';
/** What the servers call a folder. */
const path = (kind: Kind, name: string) => (kind === 'minimal' ? `INBOX.${name}` : name);
const sidebar = (app: App, name: string) => app.page.getByRole('navigation', { name: 'Mailboxes' }).locator('.item').filter({ has: app.page.getByText(name, { exact: true }) }).getByRole('link');
const page = async (app: App, name: string) => { await app.page.evaluate((name) => { location.hash = `#/settings/${name}`; }, name); };
const look = async (app: App, kind: Kind) => { if (kind === 'minimal') await app.askNow(); };
/** A filter by hand. `place`: where the mail goes, by the name of the folder. */
async function make(app: App, from: string, place: string | null, ...ticks: string[]): Promise<void> {
  await button(app.page, 'New filter').click();
  await app.page.getByLabel('From', { exact: true }).fill(from);
  if (place) await app.page.getByLabel('Where it goes').selectOption(place);
  for (const t of ticks) await app.page.getByRole('checkbox', { name: t }).click();
  await button(app.page, 'Create filter').click();
  await expect(app.page.getByText('is saved and looks at new mail from now on')).toBeVisible();
}
const row = (app: App, name: string) => app.page.locator('[data-rule]').filter({ hasText: name });
/** The filters in their order, as soon as a server that can apply them has them like that as well. */
async function settled(app: App, kind: Kind, ...names: string[]): Promise<void> {
  await expect.poll(async () => {
    const all = await app.call('rules.list', {});
    return all.every((r) => kind === 'minimal' || r.enabled === r.on_server) && all.map((r) => r.name);
  }).toEqual(names);
  await expect.poll(() => app.page.locator('[data-rule] .words b').allTextContents()).toEqual(names);
}

for (const kind of ['full', 'minimal', 'stalwart'] satisfies Kind[]) {
  test.describe(kind, () => {
    test('a filter made from a message sorts what is here at once, and what comes', async ({ app }) => {
      const { page: p } = app;
      const user = new User(kind, 'sift');
      await user.elsewhere((d) => d.create(path(kind, 'Offers')));
      for (const subject of ['Spring offers', 'Rope on sale']) await user.deliver({ subject, from: SHOP });
      await user.deliver({ subject: 'Lunch', from: FRIEND });
      await app.add(user);
      await expect.poll(() => listed(p)).toEqual(['Lunch', 'Rope on sale', 'Spring offers']);
      await app.row('Spring offers').click();
      await p.getByRole('article').getByRole('button', { name: 'More', exact: true }).click();
      await p.getByRole('menuitem', { name: 'Filter mail like this' }).click();
      await expect(p.getByLabel('From', { exact: true })).toHaveValue('offers@tide.example');
      await expect(p.getByText('2 conversations on this device match')).toBeVisible();
      await p.getByLabel('Where it goes').selectOption('Offers');
      await p.getByRole('checkbox', { name: 'Mark it as read' }).click();
      await button(p, 'Create filter').click();
      await button(p, 'Apply to mail that is already here').click();
      await expect(toast(p, 'Filter applied to 2 conversations')).toBeVisible();
      await expect.poll(() => found(user, path(kind, 'Offers'))).toEqual(['Rope on sale', 'Spring offers']);
      expect(await marks(user, 'Rope on sale', path(kind, 'Offers'))).toContain('\\seen');
      expect(await found(user, 'inbox')).toEqual(['Lunch']);

      await user.deliver({ subject: 'Last chance', from: SHOP });
      await user.deliver({ subject: 'Dinner', from: FRIEND });
      await look(app, kind);
      await expect.poll(() => found(user, path(kind, 'Offers'))).toEqual(['Last chance', 'Rope on sale', 'Spring offers']);
      await sidebar(app, 'Inbox').click();
      await expect.poll(() => listed(p)).toEqual(['Dinner', 'Lunch']);
      // Undoing means what was done to the mail that was here, not what has come since.
      await toast(p, 'Filter applied to 2 conversations').getByRole('button', { name: 'Undo' }).click();
      await expect.poll(() => listed(p)).toEqual(['Dinner', 'Lunch', 'Rope on sale', 'Spring offers']);
      await expect.poll(() => found(user, 'inbox')).toEqual(['Dinner', 'Lunch', 'Rope on sale', 'Spring offers']);
      expect(await marks(user, 'Rope on sale')).not.toContain('\\seen');
      expect(await found(user, path(kind, 'Offers'))).toEqual(['Last chance']);
    });

    test('filters work from top to bottom, can be moved and switched off, and come back where they were', async ({ app }) => {
      const { page: p } = app;
      const user = new User(kind, 'sift');
      await user.elsewhere(async (d) => { for (const f of ['Offers', 'Papers']) await d.create(path(kind, f)); });
      await app.add(user);
      await page(app, 'filters');
      await make(app, 'offers@tide.example', 'Offers');
      await make(app, 'tide.example', 'Papers', 'Star it');
      const [offers, tide] = ['From offers@tide.example', 'From tide.example'];
      await settled(app, kind, offers, tide);
      const arrive = async (subject: string) => { await user.deliver({ subject, from: SHOP }); await look(app, kind); };
      await arrive('First');
      // Both are about it. The upper one says where it goes.
      await expect.poll(() => found(user, path(kind, 'Offers'))).toEqual(['First']);
      await expect.poll(() => marks(user, 'First', path(kind, 'Offers'))).toContain('\\flagged');

      await p.getByRole('button', { name: /^Move From tide\.example/ }).press('ArrowUp');
      await settled(app, kind, tide, offers);
      await arrive('Second');
      await expect.poll(() => found(user, path(kind, 'Papers'))).toEqual(['Second']);

      await button(p, 'More for From tide.example').click();
      await p.getByRole('menuitem', { name: 'Delete' }).click();
      await settled(app, kind, offers);
      await toast(p, 'deleted').getByRole('button', { name: 'Undo' }).click();
      await settled(app, kind, tide, offers);
      await p.getByRole('switch', { name: 'Use From tide.example' }).click();
      await expect(row(app, tide)).toContainText('Switched off');
      await settled(app, kind, tide, offers);
      await arrive('Third');
      await expect.poll(() => found(user, path(kind, 'Offers'))).toEqual(['First', 'Third']);
      expect(await marks(user, 'Third', path(kind, 'Offers'))).not.toContain('\\flagged');
      expect(await found(user, 'inbox')).toEqual([]);
    });

    test('mail of a blocked sender goes to Spam, and to the inbox again when they are not blocked any more', async ({ app }) => {
      const { page: p } = app;
      const user = new User(kind, 'sift');
      await user.deliver({ subject: 'Spring offers', from: SHOP });
      await app.add(user);
      await app.row('Spring offers').click();
      await p.getByRole('article').getByRole('button', { name: 'More', exact: true }).click();
      await p.getByRole('menuitem', { name: 'Block Tide Shop' }).click();
      await p.getByRole('dialog').getByRole('button', { name: 'Block' }).click();
      await expect(toast(p, 'is blocked')).toBeVisible();
      await user.deliver({ subject: 'Last chance', from: SHOP });
      await user.deliver({ subject: 'Lunch', from: FRIEND });
      await sidebar(app, 'Inbox').click();
      await look(app, kind);
      await expect(app.row('Lunch')).toBeVisible();
      await expect.poll(() => found(user, 'spam')).toEqual(['Last chance']);
      await expect(app.row('Last chance')).toHaveCount(0);
      // Where such mail is, somebody who has changed their mind can say so.
      await p.getByRole('navigation', { name: 'Mailboxes' }).getByRole('button', { name: 'More', exact: true }).click();
      await sidebar(app, 'Spam').click();
      await app.row('Last chance').click();
      await p.getByRole('article').getByRole('button', { name: 'More', exact: true }).click();
      await p.getByRole('menuitem', { name: 'Unblock Tide Shop' }).click();
      await expect(toast(p, 'is no longer blocked')).toBeVisible();
      await user.deliver({ subject: 'Sorry', from: SHOP });
      await sidebar(app, 'Inbox').click();
      await look(app, kind);
      await expect(app.row('Sorry')).toBeVisible();
      expect(await found(user, 'spam')).toEqual(['Last chance']);
    });
  });
}

for (const kind of ['full', 'stalwart'] satisfies Kind[]) {
  test.describe(`${kind}, which has filters of its own`, () => {
    test('they go on working while the program is closed, and nothing is done twice', async ({ app }) => {
      const { page: p } = app;
      const [user, other] = [new User(kind, 'sift'), new User('full', 'sift')];
      await other.messages();
      await user.elsewhere((d) => d.create('Offers'));
      await app.add(user);
      await page(app, 'filters');
      await make(app, 'offers@tide.example', 'Offers', 'Mark it as read');
      await expect(row(app, 'From offers@tide.example')).toContainText('Runs on the server, even while Postrider is closed');
      await button(p, 'New filter').click();
      await p.getByLabel('Subject', { exact: true }).fill('timetable');
      await p.getByRole('checkbox', { name: 'Forward it' }).click();
      await p.getByLabel('Forward to').fill(other.name);
      await button(p, 'Create filter').click();
      await p.getByRole('dialog').getByRole('button', { name: 'Forward it' }).click();
      await expect(row(app, 'timetable')).toContainText('Runs on the server, even while Postrider is closed');

      await app.end();
      await user.deliver({ subject: 'Spring offers', from: SHOP });
      await user.deliver({ subject: 'New timetable', from: FRIEND });
      await expect.poll(() => found(user, 'Offers')).toEqual(['Spring offers']);
      expect(await marks(user, 'Spring offers', 'Offers')).toContain('\\seen');
      await expect.poll(() => found(other, 'inbox')).toEqual(['New timetable']);
      expect(await found(user, 'inbox')).toEqual(['New timetable']);

      await app.start();
      await expect.poll(() => listed(p)).toEqual(['New timetable']);
      await sidebar(app, 'Offers').click();
      await expect.poll(() => listed(p)).toEqual(['Spring offers']);
      // While it is running as well, each is done once, whoever sees the message first.
      await user.deliver({ subject: 'Another timetable', from: FRIEND });
      await expect.poll(() => found(other, 'inbox')).toEqual(['Another timetable', 'New timetable']);
      await user.deliver({ subject: 'Rope on sale', from: SHOP });
      await expect.poll(() => listed(p)).toEqual(['Rope on sale', 'Spring offers']);
      expect(await found(other, 'inbox')).toEqual(['Another timetable', 'New timetable']);
    });

    test('whoever writes while the user is away gets one answer', async ({ app }) => {
      const { page: p } = app;
      const [user, friend] = [new User(kind, 'sift'), new User('full', 'sift')];
      await friend.messages();
      await app.add(user);
      await page(app, 'accounts');
      const section = p.getByRole('region', { name: 'Automatic reply' });
      await section.getByRole('button', { name: 'Set up' }).click();
      const dialog = p.getByRole('dialog', { name: /^Automatic reply/ });
      await dialog.getByLabel('Subject').fill('At sea: Köln & more');
      await dialog.getByLabel('Message').fill('Back on Monday.\nGrüße!');
      await dialog.getByRole('button', { name: 'Save' }).click();
      await expect(dialog).toHaveCount(0);
      await expect(section.getByRole('button', { name: 'Edit' })).toBeVisible();
      // The server does it, so the program is not needed.
      await app.end();
      const letter = { subject: 'Are you there?', from: `<${friend.name}>`, to: `<${user.name}>` };
      await user.deliver(letter, friend.name);
      await expect.poll(async () => (await friend.messages()).length).toBe(1);
      const [answer] = await friend.messages();
      expect(answer!.subject).toBe('At sea: Köln & more');
      expect(answer!.raw).toMatch(/^Auto-Submitted: auto-replied/im);
      await user.deliver({ ...letter, subject: 'Hello?' }, friend.name);
      await expect.poll(() => found(user, 'inbox')).toEqual(['Are you there?', 'Hello?']);
      expect(await friend.messages()).toHaveLength(1);

      await app.start();
      await page(app, 'accounts');
      await section.getByRole('button', { name: 'Edit' }).click();
      await expect(dialog.getByLabel('Message')).toHaveValue('Back on Monday.\nGrüße!');
      await dialog.getByRole('switch', { name: 'Reply automatically' }).click();
      await dialog.getByRole('button', { name: 'Save' }).click();
      await expect(section.getByRole('button', { name: 'Set up' })).toBeVisible();
      const second = new User('full', 'sift');
      await second.messages();
      await user.deliver({ subject: 'Back?', from: `<${second.name}>`, to: `<${user.name}>` }, second.name);
      await expect.poll(() => found(user, 'inbox')).toContain('Back?');
      expect(await second.messages()).toEqual([]);
    });
  });
}
