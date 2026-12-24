// The calendar: from the side bar and back, making, moving and removing events, series, other calendars.
import type { Page } from '@playwright/test';
import { expect, fail, open, rpc, row, test } from './demo';

/** Always the same Wednesday, on which the demo has its week. */
async function calendar(page: Page, address = '?still#/calendar/week'): Promise<void> {
  await page.clock.install({ time: new Date('2026-06-10T09:20:00Z') });
  await open(page, address);
  await expect(page.getByRole('button', { name: 'New event' })).toBeVisible({ timeout: 30_000 });
}
const event = (page: Page, name: string | RegExp) => page.locator('main').getByRole('button', { name });
/** Where a time is in the week, for the mouse. */
async function spot(page: Page, day: number, hour: number): Promise<{ x: number; y: number }> {
  await expect(event(page, /^Colour proofs/)).toBeVisible();
  return page.evaluate(([d, h]) => {
    const grid = document.querySelector('main .scroll .grid')!.getBoundingClientRect();
    return { x: grid.left + (grid.width / 7) * (d + 0.5), y: grid.top + (grid.height / 24) * h };
  }, [day, hour] as const);
}
async function drag(page: Page, from: { x: number; y: number }, to: { x: number; y: number }): Promise<void> {
  await page.mouse.move(from.x, from.y);
  await page.mouse.down();
  await page.mouse.move((from.x + to.x) / 2, (from.y + to.y) / 2, { steps: 4 });
  await page.mouse.move(to.x, to.y, { steps: 4 });
  await page.mouse.up();
}

test('goes from the mail to the calendar and back', async ({ mail }) => {
  await mail.getByRole('button', { name: 'Calendar', exact: true }).click();
  await expect(mail.getByRole('radio', { name: 'Week' })).toBeChecked();
  await expect(event(mail, /^Editorial meeting/)).toBeVisible();
  await mail.keyboard.press('m');
  await expect(mail.getByRole('radio', { name: 'Month' })).toBeChecked();
  await mail.getByRole('button', { name: 'Mail', exact: true }).click();
  await expect(mail.getByRole('row').first()).toBeVisible();
  // It is as it was left.
  await mail.keyboard.press('g');
  await mail.keyboard.press('c');
  await expect(mail.getByRole('radio', { name: 'Month' })).toBeChecked();
});

test('makes an event where it is clicked, and takes it back', async ({ page }) => {
  await calendar(page);
  const { x, y } = await spot(page, 5, 14.1);
  await page.mouse.click(x, y);
  const quick = page.getByRole('dialog');
  await expect(quick.getByText('14:00')).toBeVisible();
  await quick.getByLabel('Title').fill('Market');
  await page.keyboard.press('Enter');
  await expect(event(page, /^Market, .*14:00/)).toBeVisible();
  await page.getByRole('button', { name: 'Undo' }).click();
  await expect(event(page, /^Market/)).toHaveCount(0);
});

test('makes an event as long as the mouse was drawn, with everything that belongs to it', async ({ page }) => {
  await calendar(page);
  await drag(page, await spot(page, 5, 10.1), await spot(page, 5, 12.1));
  const quick = page.getByRole('dialog');
  await quick.getByLabel('Title').fill('Workshop');
  await quick.getByRole('button', { name: 'More options' }).click();
  const editor = page.getByRole('dialog', { name: 'New event' });
  await expect(editor.getByLabel('Title')).toHaveValue('Workshop');
  await editor.getByLabel('Place').fill('Studio');
  await editor.getByLabel('Description').fill('Bring paper.');
  await editor.getByRole('button', { name: 'Save' }).click();
  await event(page, /^Workshop, .*10:00.*12:.*Studio/).click();
  await expect(page.getByRole('dialog').getByText('Bring paper.')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByRole('dialog')).toHaveCount(0);
});

test('moves an event with the mouse', async ({ page }) => {
  await calendar(page);
  await drag(page, await spot(page, 3, 16.2), await spot(page, 4, 14.2));
  await expect(event(page, /^Call with the printer, .*12 June.*14:00.*14:45/)).toBeVisible();
});

test('changes only one of a series, or all of them', async ({ page }) => {
  await calendar(page);
  await event(page, /^Editorial meeting/).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Edit' }).click();
  await page.getByRole('dialog', { name: 'Edit event' }).getByLabel('Title').fill('Editorial walk');
  await page.getByRole('button', { name: 'Save' }).click();
  const which = page.getByRole('dialog').last();
  await expect(which.getByRole('radio', { name: 'Only this event' })).toBeChecked();
  await which.getByRole('button', { name: 'Save' }).click();
  await expect(event(page, /^Editorial walk/)).toBeVisible();
  await page.keyboard.press('n');
  await expect(event(page, /^Editorial meeting/)).toBeVisible();

  await event(page, /^Editorial meeting/).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Delete' }).click();
  await page.getByRole('radio', { name: 'All events of the series' }).check();
  await page.getByRole('button', { name: 'Delete' }).last().click();
  await expect(event(page, /^Editorial/)).toHaveCount(0);
  await page.getByRole('button', { name: 'Undo' }).click();
  await expect(event(page, /^Editorial meeting/)).toBeVisible();
});

test('shows what two people have made of one event, and keeps what the user chooses', async ({ page }) => {
  await calendar(page);
  await page.evaluate(() => window.demo.calendar.conflict('Lunch with Ines'));
  await event(page, /^Lunch with Ines.*changed in two places/).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Keep mine' }).click();
  await expect(event(page, /^Lunch with Ines/)).toBeVisible();
  await expect(event(page, /changed in two places/)).toHaveCount(0);
});

test('shows the calendars of another account with two clicks, and hides one', async ({ page }) => {
  await calendar(page);
  await page.getByRole('button', { name: /^Show the calendars of this account/ }).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Show the calendars' }).click();
  await expect(page.getByRole('checkbox', { name: 'Home' })).toBeChecked();
  await expect(event(page, /^Climbing/)).toBeVisible();
  await page.getByRole('checkbox', { name: 'Home' }).uncheck();
  await expect(event(page, /^Climbing/)).toHaveCount(0);
});

test('adds a server, and says what is wrong with it', async ({ page }) => {
  await calendar(page);
  await page.getByRole('button', { name: 'Add a calendar server' }).click();
  const form = page.getByRole('dialog', { name: 'Add a calendar server' });
  await form.getByRole('button', { name: 'Add' }).click();
  await expect(form.getByText('Enter the address of the server.')).toBeVisible();
  await form.getByLabel('Server').fill('cloud.example.com');
  await form.getByLabel('User name').fill('robin');
  await form.getByLabel('Password', { exact: true }).fill('wrong');
  await form.getByRole('button', { name: 'Add' }).click();
  await expect(form.getByRole('alert')).toBeVisible();
  await form.getByLabel('Password', { exact: true }).fill('right');
  await form.getByRole('button', { name: 'Add' }).click();
  await expect(form).toHaveCount(0);
  expect((await rpc(page, 'calendars.list', {})).sources).toHaveLength(2);
});

test('says why an event could not be loaded', async ({ page }) => {
  await calendar(page);
  await fail(page, 'events.get');
  await event(page, /^Colour proofs/).click();
  await expect(page.getByRole('dialog').getByText('There is no connection.')).toBeVisible();
});

test('works with the keyboard alone', async ({ page }) => {
  await calendar(page, '?still#/calendar/agenda');
  await event(page, /Lunch with Ines/).focus();
  await page.keyboard.press('Enter');
  await expect(page.getByRole('dialog').getByRole('heading', { name: 'Lunch with Ines' })).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(event(page, /Lunch with Ines/)).toBeFocused();
  await page.keyboard.press('c');
  await expect(page.getByRole('dialog', { name: 'New event' }).getByLabel('Title')).toBeFocused();
  await page.keyboard.press('Escape');
  await page.keyboard.press('s');
  await expect(page.getByRole('searchbox', { name: 'Search in the calendar' })).toBeFocused();
  await page.keyboard.type('proofs');
  await expect(event(page, /Colour proofs/)).toBeVisible();
  await expect(event(page, /Lunch with Ines/)).toHaveCount(0);
});

for (const mode of ['day', 'week', 'month', 'agenda'] as const) {
  test(`fits into a small window: ${mode}`, async ({ page }) => {
    await page.setViewportSize({ width: 420, height: 630 });
    await page.clock.install({ time: new Date('2026-06-10T09:20:00Z') });
    await open(page, `?still#/calendar/${mode}`);
    // A small month has only room for one line and how many more there are.
    await expect(event(page, mode === 'month' ? /more events on Wednesday 10 June/ : /Lunch with Ines/)).toBeVisible({ timeout: 30_000 });
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    for (const b of await page.locator('main button:visible').all()) expect(await b.evaluate((e) => (e.getAttribute('aria-label') ?? e.textContent ?? '').trim())).not.toBe('');
  });
}

test('puts an invitation into the calendar when it is accepted', async ({ mail }) => {
  const { items } = await rpc(mail, 'threads.list', { view: { type: 'all', account_id: null }, offset: 0, limit: 500 });
  const invited = items.find((t) => /invitation|invite/i.test(t.subject));
  expect(invited, 'the demo has an invitation').toBeDefined();
  await open(mail, '?still#/all');
  await row(mail, invited!.subject).click();
  await mail.getByRole('button', { name: 'Yes', exact: true }).click();
  await mail.getByRole('button', { name: 'Show in the calendar' }).click();
  await expect(mail.getByRole('dialog').getByRole('heading')).toBeVisible();
  await expect(mail.getByRole('radio', { name: 'Week' })).toBeVisible();
});
