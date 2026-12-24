// The passphrase that protects the mail, and what the user does with it.
import type { Page } from '@playwright/test';
import { expect, type App } from './app';

export const PASSPHRASE = 'copper kettle on the north shore';
/** Making a key from it takes long on purpose, and much longer on a busy computer. */
export const LONG = 30_000;
export const heading = (page: Page, name: string) => page.getByRole('heading', { name });

export async function protect(app: App): Promise<void> {
  const { page } = app;
  await page.evaluate(() => { location.hash = '#/settings/security'; });
  await page.getByRole('button', { name: 'Set a passphrase' }).click();
  await page.getByLabel('New passphrase').fill(PASSPHRASE);
  await page.getByLabel('The same again').fill(PASSPHRASE);
  await page.getByRole('button', { name: 'Set passphrase', exact: true }).click();
  await expect(page.getByText('Your mail is protected by the passphrase now')).toBeVisible({ timeout: LONG });
  await page.goBack();
}
export async function unlock(page: Page, passphrase = PASSPHRASE): Promise<void> {
  await page.getByLabel('Passphrase').fill(passphrase);
  await page.getByRole('button', { name: 'Unlock' }).click();
  await expect(page.getByRole('button', { name: 'Unlocking' })).toHaveCount(0, { timeout: LONG });
}
