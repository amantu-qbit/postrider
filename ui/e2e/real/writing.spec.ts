// Writing and sending, up to what arrives.
import type { Locator, Page } from '@playwright/test';
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from './app';
import { User } from './servers';

const windows = (page: Page) => page.locator('[data-composer]');
const text = (at: Locator) => at.getByRole('textbox', { name: 'Message' });
async function compose(page: Page, to: string, subject: string, body: string): Promise<Locator> {
  await page.keyboard.press('c');
  const w = windows(page).last();
  await expect(w.getByRole('combobox', { name: 'To', exact: true })).toBeFocused();
  await page.keyboard.type(`${to},`);
  await w.getByRole('textbox', { name: 'Subject' }).fill(subject);
  await text(w).click();
  await page.keyboard.type(body);
  return w;
}

test('a message with a file arrives once, and its copy is in Sent once', async ({ app }) => {
  const { page } = app;
  const [me, you] = [new User('full'), new User('full')];
  await app.add(me, { undo_send_secs: 5 });
  const w = await compose(page, you.name, 'Plan of the harbour', 'As promised.');
  const file = join(app.data, 'plan.txt');
  writeFileSync(file, 'Pier 4 is closed.');
  await page.evaluate((file) => (window as unknown as { bridge: { picks: string[][] } }).bridge.picks.push([file]), file);
  await w.getByRole('button', { name: 'Attach files' }).click();
  await expect(w.getByRole('button', { name: 'Remove plan.txt' })).toBeVisible();
  await page.keyboard.press('Control+Enter');
  await expect(windows(page)).toHaveCount(0);
  expect(await you.messages()).toEqual([]);
  await expect.poll(async () => (await you.messages()).length, { timeout: 15_000 }).toBe(1);
  const [got] = await you.messages();
  expect(got!.subject).toBe('Plan of the harbour');
  expect(got!.raw).toMatch(/filename="?plan\.txt"?/);
  expect(got!.raw).not.toMatch(/^(Bcc|X-Mailer|User-Agent):/im);
  // The engine looks first whether this server keeps a copy by itself.
  await expect.poll(async () => (await me.messages('Sent')).map((m) => m.subject), { timeout: 30_000 }).toEqual(['Plan of the harbour']);
  await page.waitForTimeout(3_000);
  expect((await you.messages()).length).toBe(1);
  expect((await me.messages('Sent')).length).toBe(1);
});

test('taken back in time, nobody gets it', async ({ app }) => {
  const { page } = app;
  const [me, you] = [new User('full'), new User('full')];
  await app.add(me, { undo_send_secs: 5 });
  await compose(page, you.name, 'In anger', 'I quit!');
  await page.keyboard.press('Control+Enter');
  await page.getByRole('button', { name: 'Undo' }).click();
  await expect(text(windows(page).last())).toContainText('I quit!');
  await page.waitForTimeout(7_000);
  expect(await you.messages()).toEqual([]);
});

test('an answer stays in its conversation, on both sides', async ({ app }) => {
  const { page } = app;
  const [me, you] = [new User('full'), new User('stalwart')];
  await app.add(me, { undo_send_secs: 0 });
  await app.add(you, { undo_send_secs: 0 });
  await me.deliver({ subject: 'Lunch?', text: 'At one?', from: `You <${you.name}>` });
  await app.row('Lunch?').click();
  await page.keyboard.press('r');
  await expect(text(windows(page).last())).toBeFocused();
  await page.keyboard.type('Yes, gladly.');
  await page.keyboard.press('Control+Enter');
  await expect.poll(async () => (await you.messages()).map((m) => m.subject)).toEqual(['Re: Lunch?']);
  const [got] = await you.messages();
  expect(got!.raw).toMatch(/^In-Reply-To: <.+>/im);
  expect(got!.raw).toContain('Yes, gladly.');
});

test('what was written survives the power going', async ({ app }) => {
  const { page } = app;
  const [me, you] = [new User('full'), new User('full')];
  await app.add(me);
  const w = await compose(page, you.name, 'Half a letter', 'Dear all, as you know');
  await expect(w.getByText('Saved', { exact: true })).toBeVisible();
  await app.end('SIGKILL');
  await app.start();
  await page.getByRole('navigation').getByRole('link', { name: /^Drafts/ }).first().click();
  await app.row('Half a letter').click();
  await expect(text(windows(page).last())).toContainText('Dear all, as you know');
  // Other devices can go on with it, too.
  await expect.poll(async () => (await me.messages('Drafts')).map((m) => m.subject), { timeout: 20_000 }).toEqual(['Half a letter']);
});
