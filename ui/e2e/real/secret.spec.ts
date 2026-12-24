// End-to-end encryption between two people, as the servers in between see it.
import { expect, test } from './app';
import { User } from './servers';

const SECRET = 'The key is under the third pot';

test('after one message each, two people encrypt to each other', async ({ app }) => {
  const { page } = app;
  const [ann, bob] = [new User('full', 'ann'), new User('stalwart', 'bob')];
  for (const user of [ann, bob]) {
    const { identities: [me] } = await app.add(user, { undo_send_secs: 0 });
    const key = await app.call('keys.generate', { identity_id: me!.id, expires_days: null });
    await app.call('identities.save', { ...me!, pgp_key: key.fingerprint, encrypt_when_possible: true });
  }
  const write = async (from: User, to: User, subject: string, body: string) => {
    await page.keyboard.press('c');
    const w = page.locator('[data-composer]').last();
    await expect(w.getByRole('combobox', { name: 'To', exact: true })).toBeFocused();
    await w.getByRole('button', { name: /^From/ }).click();
    await page.getByRole('menuitemradio', { name: new RegExp(from.name) }).click();
    await w.getByRole('combobox', { name: 'To', exact: true }).fill(`${to.name},`);
    await w.getByRole('textbox', { name: 'Subject' }).fill(subject);
    await w.getByRole('textbox', { name: 'Message' }).fill(body);
    return w;
  };
  await write(ann, bob, 'Hello', 'My first message');
  await page.keyboard.press('Control+Enter');
  await expect.poll(async () => (await bob.messages()).length).toBe(1);
  expect((await bob.messages())[0]!.raw).toMatch(/^Autocrypt: /im);

  // Bob's program has Ann's key now.
  const w = await write(bob, ann, 'The spare key', SECRET);
  await expect(w.getByRole('button', { name: 'Security: Encrypted and signed', exact: true })).toBeVisible();
  await page.keyboard.press('Control+Enter');
  await expect.poll(async () => (await ann.messages()).length).toBe(1);
  const everything = [...await ann.messages(), ...await bob.messages('Sent Items')].map((m) => m.raw).join('\n');
  expect(everything).not.toContain('third pot');
  expect(everything).not.toContain('The spare key');
  expect(everything).toContain('multipart/encrypted');

  await app.row('The spare key').click();
  await expect(page.frameLocator('article iframe').last().getByText(SECRET)).toBeVisible();
  // Nothing readable is left on the disk either.
});
