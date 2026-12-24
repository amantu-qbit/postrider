// What to do when parts of the database cannot be read any more. Most of it still can, so nobody is stopped from
// going on, and whoever starts over should have looked first at what exists only here.
import { router } from './router.svelte';
import { dialogs } from './ui.svelte';

export async function explainDamage(): Promise<void> {
  const goes = await dialogs.confirm({
    title: 'Some of the mail on this device is damaged',
    text: 'Parts of the database cannot be read, for example after a disk error. Your mail on the servers is not affected.\n\nYou can go on with the rest, but some messages do not open, and new mail may not be stored. To put it right, erase this device and add your accounts again. Everything is downloaded anew then.\n\nWhat exists only here is lost with that, so send or copy your drafts first, and export your encryption keys.',
    confirm: 'Go to the settings',
    cancel: 'Not now',
  });
  if (goes) router.settings('security');
}
