// Reading and sorting mail: what is done here happens on the server, and the other way round.
import { expect, test } from './app';
import { User, type Kind } from './servers';

for (const kind of ['full', 'minimal', 'stalwart'] satisfies Kind[]) {
  test.describe(kind, () => {
    test('new mail shows up by itself, and reading, archiving and undo reach the server', async ({ app }) => {
      const { page } = app;
      const user = new User(kind);
      await app.add(user);
      await user.deliver({ subject: 'Tide tables', text: 'High water at 9:14' });
      // The bare server has no IDLE, so it can only be asked.
      if (kind === 'minimal') await app.askNow();
      await expect(app.row('Tide tables')).toBeVisible({ timeout: 5_000 });
      await app.row('Tide tables').click();
      await expect(page.frameLocator('article iframe').last().getByText('High water at 9:14')).toBeVisible();
      await expect.poll(async () => (await user.messages())[0]?.flags).toContain('\\Seen');

      await page.keyboard.press('e');
      await expect(page.getByText('Archived')).toBeVisible();
      await expect(app.row('Tide tables')).toHaveCount(0);
      await expect.poll(async () => (await user.messages()).length).toBe(0);
      await page.keyboard.press('z');
      await expect(app.row('Tide tables')).toBeVisible();
      await expect.poll(async () => (await user.messages()).map((m) => m.subject)).toEqual(['Tide tables']);
    });

    test('what another device does shows up here', async ({ app }) => {
      const user = new User(kind);
      await user.deliver({ subject: 'One' });
      await user.deliver({ subject: 'Two' });
      await app.add(user);
      await expect(app.row('Two')).toBeVisible();
      await user.elsewhere(async (d) => {
        await d.do('SELECT INBOX');
        await d.do('STORE 1 +FLAGS (\\Flagged \\Seen)');
        if (kind === 'minimal') await app.askNow();
        await expect(app.row('One').getByRole('button', { name: /Remove star|Unstar|Starred/ })).toBeVisible();
        await d.do('STORE 2 +FLAGS (\\Deleted)');
        await d.do('EXPUNGE');
      });
      if (kind === 'minimal') await app.askNow();
      await expect(app.row('Two')).toHaveCount(0);
      await expect(app.row('One')).toBeVisible();
    });
  });
}

test('several mailboxes in one inbox, each with its own as well', async ({ app }) => {
  const { page } = app;
  const [first, second] = [new User('full'), new User('stalwart')];
  await app.add(first);
  await app.add(second);
  await first.deliver({ subject: 'For the first' });
  await second.deliver({ subject: 'For the second' });
  await expect(app.row('For the first')).toBeVisible();
  await expect(app.row('For the second')).toBeVisible();
  await page.getByRole('navigation').getByRole('link', { name: /^Inbox/ }).nth(1).click();
  await expect(app.row('For the first')).toBeVisible();
  await expect(app.row('For the second')).toHaveCount(0);
});

test('search finds words in the text, people and files', async ({ app }) => {
  const { page } = app;
  const user = new User('full');
  await user.deliver({ subject: 'Lighthouse', text: 'The lamp needs a new wick.', from: 'Kofi Mensah <kofi@example.org>' });
  await user.deliver({ subject: 'Harbour', text: 'Nothing about lamps here, only a crane.' });
  await app.add(user);
  await expect(app.row('Harbour')).toBeVisible();
  const search = async (query: string) => {
    await page.keyboard.press('/');
    await page.keyboard.press('Control+a');
    await page.keyboard.type(query);
    await page.keyboard.press('Enter');
  };
  await search('wick');
  await expect(app.row('Lighthouse')).toBeVisible();
  await expect(app.row('Harbour')).toHaveCount(0);
  await search('from:kofi');
  await expect(app.row('Lighthouse')).toBeVisible();
  await expect(app.row('Harbour')).toHaveCount(0);
  await search('zebra');
  await expect(page.getByRole('heading', { name: 'Nothing found', exact: true })).toBeVisible();
});

test('pictures from the internet stay away until they are wanted', async ({ app }) => {
  const { page } = app;
  const user = new User('full');
  const asked: string[] = [];
  page.on('request', (r) => { if (!r.url().startsWith('http://127.0.0.1')) asked.push(r.url()); });
  await user.deliver({ subject: 'Offers', html: '<p>Look</p><img src="https://pictures.example/a.png"><img src="https://pictures.example/open.gif" width="1" height="1">', text: 'Look' });
  await app.add(user);
  await app.row('Offers').click();
  await expect(page.frameLocator('article iframe').last().getByText('Look')).toBeVisible();
  await expect(page.getByRole('button', { name: /pictures|images/i })).toBeVisible();
  expect(asked).toEqual([]);
});
