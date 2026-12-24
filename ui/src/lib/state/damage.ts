// What to do when parts of the database cannot be read any more. Most of it still can, so nobody is stopped from
// going on, and whoever starts over should have looked first at what exists only here.
import { t } from '$lib/i18n/i18n.svelte';
import { router } from './router.svelte';
import { dialogs } from './ui.svelte';

export async function explainDamage(): Promise<void> {
  const goes = await dialogs.confirm({
    title: t('sync.someOfTheMailOnThis'),
    text: t('sync.partsOfTheDatabaseCannotBe'),
    confirm: t('sync.goToTheSettings'),
    cancel: t('common.notNow'),
  });
  if (goes) router.settings('security');
}
