// What people do with their mail all day. It has to happen on the server, where every other device sees it, and
// undoing it has to put everything back.
import { expect, test, type App } from './app';
import { button, found, listed, marks, toast, toolbar } from './places';
import { User, type Kind } from './servers';

const select = async (app: App, ...subjects: string[]) => {
  for (const s of subjects) await app.row(s).getByRole('checkbox', { name: 'Select' }).click();
};
/** Without the push that this server does not have, somebody has to ask. */
const look = async (app: App, kind: Kind) => { if (kind === 'minimal') await app.askNow(); };

for (const kind of ['full', 'minimal', 'stalwart'] satisfies Kind[]) {
  test.describe(kind, () => {
    test('what is archived, reported and deleted is there on the server, and comes back step by step', async ({ app }) => {
      const { page } = app;
      const user = new User(kind, 'sort');
      for (const subject of ['Old list', 'Tide tables', 'You have won']) await user.deliver({ subject });
      await app.add(user);
      await expect.poll(() => listed(page)).toEqual(['Old list', 'Tide tables', 'You have won']);
      // In the row, in the toolbar and by keyboard.
      await app.row('Tide tables').hover();
      await app.row('Tide tables').getByRole('button', { name: 'Archive' }).click();
      await expect(app.row('Tide tables')).toHaveCount(0);
      await select(app, 'You have won');
      await button(page, 'Report spam').click();
      await expect(app.row('You have won')).toHaveCount(0);
      await page.keyboard.press('j');
      await page.keyboard.press('#');
      await expect(page.locator('.row')).toHaveCount(0);
      await expect.poll(() => found(user, 'archive')).toEqual(['Tide tables']);
      await expect.poll(() => found(user, 'spam')).toEqual(['You have won']);
      await expect.poll(() => found(user, 'trash')).toEqual(['Old list']);
      expect(await found(user, 'inbox')).toEqual([]);

      await page.keyboard.press('z');
      await expect.poll(() => listed(page)).toEqual(['Old list']);
      await expect.poll(() => found(user, 'inbox')).toEqual(['Old list']);
      // Twice in a row, without waiting for the first.
      await page.keyboard.press('z');
      await page.keyboard.press('z');
      await expect.poll(() => listed(page)).toEqual(['Old list', 'Tide tables', 'You have won']);
      await expect.poll(() => found(user, 'inbox')).toEqual(['Old list', 'Tide tables', 'You have won']);
      for (const place of ['archive', 'spam', 'trash']) expect(await found(user, place), place).toEqual([]);
    });

    test('stars, importance and what is read are the same on every device', async ({ app }) => {
      const { page } = app;
      const user = new User(kind, 'sort');
      await user.deliver({ subject: 'Tide tables' });
      await app.add(user);
      const row = app.row('Tide tables');
      // Over IMAP, this server has a name of its own for it.
      const important = kind === 'stalwart' ? '\\important' : '$important';
      await row.getByRole('button', { name: 'Add star' }).click();
      await expect(row.getByRole('button', { name: 'Remove star' })).toBeVisible();
      await expect.poll(() => marks(user, 'Tide tables')).toContain('\\flagged');
      await page.keyboard.press('j');
      await page.keyboard.press('Shift+I');
      await expect.poll(() => marks(user, 'Tide tables')).toContain('\\seen');
      await expect(page.getByRole('navigation').getByRole('link', { name: /^Inbox/ }).first()).not.toContainText('1');
      await page.keyboard.press('Shift+U');
      await expect.poll(() => marks(user, 'Tide tables')).not.toContain('\\seen');
      await expect(page.getByRole('navigation').getByRole('link', { name: /^Inbox/ }).first()).toContainText('1');
      await page.keyboard.press('=');
      await expect.poll(() => marks(user, 'Tide tables')).toContain(important);
      for (let i = 0; i < 4; i++) await page.keyboard.press('z');
      await expect(row.getByRole('button', { name: 'Add star' })).toBeVisible();
      await expect.poll(async () => (await marks(user, 'Tide tables')).filter((f) => ['\\flagged', '\\seen', important].includes(f))).toEqual([]);

      await user.elsewhere(async (d) => {
        await d.do('SELECT INBOX');
        await d.do('STORE 1 +FLAGS (\\Flagged)');
      });
      await look(app, kind);
      await expect(row.getByRole('button', { name: 'Remove star' })).toBeVisible();
    });

    test('several labels for several at once, also where only some have them', async ({ app }) => {
      const { page } = app;
      const user = new User(kind, 'sort');
      for (const subject of ['Chart', 'Compass', 'Rope']) await user.deliver({ subject });
      await app.add(user);
      await expect.poll(() => listed(page)).toEqual(['Chart', 'Compass', 'Rope']);
      const labels = page.getByRole('listbox', { name: 'Labels' });
      /** What the server says. There, labels are folders on one server and keywords on the others. */
      const has = async (subject: string) => {
        if (kind === 'stalwart') return (await Promise.all(['To buy', 'Käufe'].map(async (l) => ((await found(user, l.replace('ä', '&AOQ-'))).includes(subject) ? [l] : [])))).flat();
        const flags = await marks(user, subject);
        return [['To buy', 'to_buy'], ['Käufe', 'k=c3=a4ufe']].filter(([, k]) => flags.includes(k!)).map(([l]) => l);
      };
      const create = async (name: string) => {
        await page.keyboard.press('l');
        await page.getByRole('textbox', { name: 'Find a label' }).fill(name);
        await page.keyboard.press('Enter');
        await page.getByRole('dialog').getByRole('button', { name: 'Create' }).click();
        await expect(page.getByRole('dialog')).toHaveCount(0);
      };
      await select(app, 'Chart');
      await create('To buy');
      await expect.poll(() => has('Chart')).toEqual(['To buy']);
      await select(app, 'Compass');
      await create('Käufe');
      for (const s of ['Chart', 'Compass']) await expect(app.row(s)).toContainText('Käufe');
      await expect.poll(() => has('Compass')).toEqual(['Käufe']);

      await page.keyboard.press('l');
      await expect(labels.getByRole('option', { name: 'To buy' })).toHaveAttribute('aria-checked', 'mixed');
      await expect(labels.getByRole('option', { name: 'Käufe' })).toHaveAttribute('aria-checked', 'true');
      await labels.getByRole('option', { name: 'To buy' }).click();
      await expect(labels.getByRole('option', { name: 'To buy' })).toHaveAttribute('aria-checked', 'true');
      await labels.getByRole('option', { name: 'Käufe' }).click();
      await page.keyboard.press('Escape');
      for (const s of ['Chart', 'Compass']) await expect.poll(() => has(s)).toEqual(['To buy']);
      expect(await found(user, 'inbox')).toEqual(['Chart', 'Compass', 'Rope']);
      // Taken back, each has what it had.
      await page.keyboard.press('z');
      await page.keyboard.press('z');
      await expect.poll(() => has('Chart')).toEqual(['To buy', 'Käufe']);
      await expect.poll(() => has('Compass')).toEqual(['Käufe']);
      expect(await has('Rope')).toEqual([]);
    });

    /** Where mail can be put, by the name it has on this server. */
    const folder = kind === 'minimal' ? 'INBOX.Papers' : 'Papers';
    test('mail that is filed in a folder can be brought back, also after another device has touched it', async ({ app }) => {
      const { page } = app;
      const user = new User(kind, 'sort');
      for (const subject of ['Invoice', 'Receipt']) await user.deliver({ subject });
      await user.elsewhere((d) => d.create(folder));
      await app.add(user);
      await expect.poll(() => listed(page)).toEqual(['Invoice', 'Receipt']);
      await select(app, 'Invoice', 'Receipt');
      await page.keyboard.press('v');
      await page.getByRole('textbox', { name: 'Find a folder' }).fill('pap');
      await expect(page.getByRole('listbox', { name: 'Folders' }).getByRole('option')).toHaveText(['Papers']);
      await page.keyboard.press('Enter');
      await expect(toast(page, '2 conversations moved to Papers')).toBeVisible();
      await expect.poll(() => found(user, folder)).toEqual(['Invoice', 'Receipt']);
      expect(await found(user, 'inbox')).toEqual([]);
      // Somebody reads one of them on the telephone, and gives it a star.
      await user.elsewhere(async (d) => {
        await d.do(`SELECT "${folder}"`);
        await d.do('STORE 1:* +FLAGS (\\Seen \\Flagged)');
      });
      await toast(page, 'moved to Papers').getByRole('button', { name: 'Undo' }).click();
      await expect.poll(() => listed(page)).toEqual(['Invoice', 'Receipt']);
      await expect.poll(() => found(user, 'inbox')).toEqual(['Invoice', 'Receipt']);
      expect(await found(user, folder)).toEqual([]);
      for (const s of ['Invoice', 'Receipt']) expect(await marks(user, s)).toEqual(expect.arrayContaining(['\\seen', '\\flagged']));
    });

    test('snoozed mail comes back by itself, and muted conversations stay away', async ({ app }) => {
      const { page } = app;
      const user = new User(kind, 'sort');
      await user.deliver({ subject: 'Dentist' });
      await user.deliver({ subject: 'Party', headers: ['X-Id: 1'], from: 'Kofi <kofi@example.org>' });
      await app.add(user);
      await expect.poll(() => listed(page)).toEqual(['Dentist', 'Party']);
      await app.row('Dentist').hover();
      await app.row('Dentist').getByRole('button', { name: 'Snooze' }).click();
      await page.getByRole('menu', { name: 'Snooze' }).getByRole('menuitem', { name: /^Tomorrow/ }).click();
      await expect(toast(page, 'Conversation snoozed until')).toBeVisible();
      await expect.poll(() => listed(page)).toEqual(['Party']);
      await page.getByRole('navigation').getByRole('link', { name: /^Snoozed/ }).first().click();
      await expect(app.row('Dentist')).toBeVisible();
      // Nobody waits until tomorrow here, so it is told to come back in a moment.
      const { items } = await app.call('threads.list', { view: { type: 'snoozed', account_id: null }, offset: 0, limit: 10 });
      await app.call('actions.apply', { action: { type: 'snooze', until: Math.floor(Date.now() / 1000) + 3 }, target: { type: 'threads', ids: items.map((t) => t.id), view: null } });
      await page.getByRole('navigation').getByRole('link', { name: /^Inbox/ }).first().click();
      await expect(app.row('Dentist')).toBeVisible();

      await app.row('Party').click({ button: 'right' });
      await page.getByRole('menuitem', { name: 'Mute' }).click();
      await expect(app.row('Party')).toHaveCount(0);
      const [first] = await user.elsewhere(async (d) => d.messages((await d.folders()).find((f) => f.endsWith('Archive'))!));
      const id = /^Message-ID: (.*)$/im.exec(first!.raw)![1]!.trim();
      await user.deliver({ subject: 'Re: Party', headers: [`In-Reply-To: ${id}`, `References: ${id}`] });
      await user.deliver({ subject: 'Lunch' });
      await look(app, kind);
      await expect(app.row('Lunch')).toBeVisible();
      await expect(app.row('Party')).toHaveCount(0);
    });
  });
}
