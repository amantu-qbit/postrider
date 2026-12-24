// Reading: what letters bring with them, and what of it reaches the world outside.
import { existsSync, mkdirSync, readdirSync, readFileSync } from 'node:fs';
import { basename, join } from 'node:path';
import type { Page } from '@playwright/test';
import { expect, test } from './app';
import { User } from './servers';
import { picture, Web } from './web';

const words = (page: Page) => page.locator('article iframe').last().contentFrame().locator('body');
const more = async (page: Page, what: string) => {
  await page.locator('article').last().getByRole('button', { name: 'More', exact: true }).click();
  await page.getByRole('menuitem', { name: what, exact: true }).click();
};
/** What the next dialog of the system returns. */
const choose = (page: Page, folder: string) => page.evaluate((folder) => void (window as unknown as { bridge: { picks: string[][] } }).bridge.picks.push([folder]), folder);

/** A letter of several parts, as lines. */
const letter = (subject: string, parts: string[], headers: string[] = []): string =>
  [`From: Ines Carvalho <ines@example.org>`, `Subject: ${subject}`, `Date: ${new Date().toUTCString().replace('GMT', '+0000')}`, `Message-ID: <${Math.random().toString(36).slice(2)}@example.org>`,
    'MIME-Version: 1.0', ...headers, 'Content-Type: multipart/mixed; boundary="part"', '', ...parts.map((p) => `--part\n${p}\n`), '--part--', ''].join('\n');
const text = (words: string) => `Content-Type: text/plain; charset=utf-8\n\n${words}`;
const file = (name: string, content: Buffer, type = 'application/octet-stream') =>
  `Content-Type: ${type}; name="${name}"\nContent-Disposition: attachment; filename="${name}"\nContent-Transfer-Encoding: base64\n\n${content.toString('base64').replace(/.{76}/g, '$&\n')}`;

test.describe('pictures from the web', () => {
  let web: Web;
  test.beforeEach(async () => { web = await Web.open(); });
  test.afterEach(() => web.close());
  const from = 'Harbour News <news@example.org>';
  const issue = (n: number) => ({ from, subject: `Harbour News ${n}`, html: `<h1>Number ${n}</h1><img src="https://cdn.full.test/${n}.png" width="400" height="20" alt="Boats"><img src="https://cdn.full.test/${n}.gif?you" width="1" height="1">` });
  const boats = (page: Page) => words(page).getByRole('img', { name: 'Boats' });
  const loaded = (page: Page) => boats(page).evaluate((i: HTMLImageElement) => i.complete && i.naturalWidth > 0);

  test('stay away until they are asked for, and a sender can be trusted with them', async ({ app }) => {
    const { page } = app;
    const user = new User();
    await app.add(user, { proxy: web.proxy });
    await user.deliver(issue(1));
    await app.row('Harbour News 1').click();
    await expect(boats(page)).toBeVisible();
    expect(web.asked).toEqual([]);
    await page.getByRole('button', { name: 'Show pictures' }).click();
    await expect.poll(() => loaded(page)).toBe(true);
    // What only counts readers is never fetched, and whoever serves the picture learns nothing but that.
    expect(web.asked.map((a) => a.url)).toEqual(['https://cdn.full.test/1.png']);
    expect(Object.keys(web.asked[0]!.headers).sort()).toEqual(['accept', 'accept-encoding', 'host', 'user-agent']);
    // The shape is that of the letter, not of the file.
    expect(await boats(page).evaluate((i) => [i.clientWidth, i.clientHeight])).toEqual([400, 20]);

    await page.keyboard.press('u');
    await user.deliver(issue(2));
    await app.row('Harbour News 2').click();
    await page.getByRole('button', { name: 'Always from this sender' }).click();
    await expect.poll(() => loaded(page)).toBe(true);
    await page.keyboard.press('u');
    await user.deliver(issue(3));
    await app.row('Harbour News 3').click();
    await expect.poll(() => loaded(page)).toBe(true);
    await expect(page.getByRole('button', { name: 'Show pictures' })).toHaveCount(0);
    expect(web.asked.map((a) => a.url)).toEqual([1, 2, 3].map((n) => `https://cdn.full.test/${n}.png`));
  });

  test('that did not come are asked for again', async ({ app, page }) => {
    // The browser writes down every one of them.
    app.expected = /404/;
    const user = new User();
    await app.add(user, { proxy: web.proxy, load_remote_images: 'always' });
    web.broken = true;
    await user.deliver(issue(4));
    await app.row('Harbour News 4').click();
    await expect(page.getByText('1 picture could not be loaded.')).toBeVisible();
    web.broken = false;
    await page.getByRole('button', { name: 'Try again' }).click();
    await expect.poll(() => loaded(page)).toBe(true);
    await expect(page.getByText('could not be loaded')).toHaveCount(0);
  });

  test('hold up nobody who wants to read', async ({ app }) => {
    const { page } = app;
    const user = new User();
    await app.add(user, { proxy: web.proxy });
    await app.call('senders.trust', { sender: 'news@example.org', allow_images: true });
    const goOn = web.hold();
    await user.deliver({ from, subject: 'Many words', html: `${'<p>One line after the other.</p>'.repeat(6)}<img src="https://cdn.full.test/slow.png" alt="Boats"><p>The <a href="https://harbour.full.test/last">last line</a></p>` });
    await app.row('Many words').click();
    const last = words(page).getByRole('link', { name: 'last line' });
    await expect(last).toBeInViewport({ timeout: 5_000 });
    await expect.poll(() => web.asked.length).toBe(1);
    await last.click();
    await expect.poll(() => app.opened()).toEqual([{ url: 'https://harbour.full.test/last' }]);
    expect(await loaded(page)).toBe(false);
    goOn();
    await expect.poll(() => loaded(page)).toBe(true);
  });
});

test('a link says where it leads, and one that says something else is asked about', async ({ app }) => {
  const { page } = app;
  const user = new User();
  await app.add(user);
  await user.deliver({ subject: 'Two links', html: '<a href="https://harbour.example/tides?day=3">Tide tables</a> or <a href="https://harbour.example.evil.test/">https://harbour.example/</a>' });
  await app.row('Two links').click();
  await words(page).getByRole('link', { name: 'Tide tables' }).hover();
  await expect(page.getByText('https://harbour.example/tides?day=3')).toBeVisible();
  await words(page).getByRole('link', { name: 'Tide tables' }).click();
  await expect.poll(() => app.opened()).toEqual([{ url: 'https://harbour.example/tides?day=3' }]);

  await words(page).getByRole('link', { name: 'https://harbour.example/' }).click();
  const question = page.getByRole('dialog');
  await expect(question).toContainText('harbour.example.evil.test');
  await question.getByRole('button', { name: 'Stay here' }).click();
  expect(await app.opened()).toEqual([]);
});

test.describe('attachments', () => {
  const content = { 'photo.png': picture, 'notes (1).txt': Buffer.from('Bring a rope.\r\n'), 'setup.exe': Buffer.from('MZ\0\0 not really') };
  const all = letter('Three files', [text('Here they are.'), ...Object.entries(content).map(([name, c]) => file(name, c))]);

  for (const kind of ['full', 'minimal', 'stalwart'] as const) {
    test(`are saved as they were sent, and opened (${kind})`, async ({ app }) => {
      const { page } = app;
      const user = new User(kind);
      await user.deliver(all);
      await app.add(user);
      await app.row('Three files').click();
      const list = page.getByRole('region', { name: 'Attachments' });
      await expect(list.getByRole('listitem')).toHaveCount(3);
      const folder = join(app.data, 'saved');
      mkdirSync(folder);
      await choose(page, folder);
      await list.getByRole('button', { name: 'Save all' }).click();
      await expect(page.getByText('3 files saved')).toBeVisible();
      const saved = readdirSync(folder);
      expect(saved.sort()).toEqual(Object.keys(content).sort());
      for (const name of saved) expect(readFileSync(join(folder, name)).equals(content[name as keyof typeof content]), name).toBe(true);

      await list.getByRole('button', { name: 'Open notes (1).txt' }).click();
      await expect.poll(async () => (await app.opened()).map((o) => basename(o.file ?? '') + readFileSync(o.file!, 'utf8'))).toEqual(['notes (1).txtBring a rope.\r\n']);
      // A second one by the same name takes nothing from the first.
      await choose(page, folder);
      await list.getByRole('button', { name: 'Save photo.png' }).click();
      await expect(page.getByText('Saved photo (1).png')).toBeVisible();

      await list.getByRole('button', { name: 'Open setup.exe' }).click();
      const question = page.getByRole('dialog', { name: 'This file can run programs' });
      await question.getByRole('button', { name: 'Cancel' }).click();
      expect(await app.opened()).toEqual([]);
    });
  }

  test('that are messages are read here, with their own files', async ({ app }) => {
    const { page } = app;
    const user = new User();
    const rope = Buffer.from('12 m, 10 mm');
    const inner = letter('The rope', [text('It has to hold two.'), file('rope.txt', rope)]).replace('Ines Carvalho <ines@example.org>', 'Tomás <tomas@example.net>');
    await user.deliver(letter('Look at this', [text('What do you think?'), `Content-Type: message/rfc822\n\n${inner}`]));
    await app.add(user);
    await app.row('Look at this').click();
    // Nobody has given it a name.
    await page.getByRole('button', { name: 'Open The rope.eml' }).click();
    const viewer = page.getByRole('dialog', { name: 'The rope' });
    await expect(viewer).toContainText('Tomás <tomas@example.net>');
    await expect(viewer.locator('iframe').contentFrame().getByText('It has to hold two.')).toBeVisible();
    await choose(page, app.data);
    await viewer.getByRole('button', { name: 'Save rope.txt' }).click();
    await expect.poll(() => existsSync(join(app.data, 'rope.txt')) && readFileSync(join(app.data, 'rope.txt')).equals(rope)).toBe(true);
    await page.keyboard.press('Escape');
    await expect(viewer).toHaveCount(0);
    await expect(words(page)).toContainText('What do you think?');
  });
});

test('the original is shown and saved as the server has it', async ({ app }) => {
  const { page } = app;
  const user = new User();
  await user.deliver(letter('Plain facts', [text('Grüße aus dem Hafen')], ['X-Boat: Mathilda']));
  await app.add(user);
  await app.row('Plain facts').click();
  await more(page, 'Show original');
  const source = page.getByRole('dialog');
  await expect(source).toContainText('X-Boat: Mathilda');
  await page.keyboard.press('Escape');
  await more(page, 'Save as file');
  await expect(page.getByText('Saved Plain facts.eml')).toBeVisible();
  const [there] = await user.messages();
  expect(readFileSync(join(app.data, 'downloads', 'Plain facts.eml'), 'latin1')).toBe(there!.raw);
});

test('text in both directions stands where it belongs', async ({ app }) => {
  const { page } = app;
  const user = new User();
  await app.add(user);
  await user.deliver({ from: 'דנה לוי <dana@example.org>', subject: 'שלום from the harbour', text: 'שלום לכולם\n\nHello everybody' });
  await app.row('שלום').click();
  const side = (line: string) => words(page).evaluate((body, line) => {
    const all = document.createTreeWalker(body, NodeFilter.SHOW_TEXT);
    while (all.nextNode()) {
      const node = all.currentNode, at = node.textContent!.indexOf(line);
      if (at < 0) continue;
      const range = document.createRange();
      range.setStart(node, at);
      range.setEnd(node, at + line.length);
      const [text, page] = [range.getBoundingClientRect(), body.getBoundingClientRect()];
      return text.left - page.left < page.right - text.right ? 'left' : 'right';
    }
    return 'nowhere';
  }, line);
  await expect(words(page).getByText('שלום לכולם')).toBeVisible();
  // The frame may not have its width yet.
  await expect.poll(async () => [await side('שלום לכולם'), await side('Hello everybody')]).toEqual(['right', 'left']);
});
