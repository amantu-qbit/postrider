<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  import Radios from '$lib/components/form/Radios.svelte';
  import Section from '$lib/components/form/Section.svelte';
  import { app } from '$lib/state/app.svelte';
  import { attempt } from '$lib/state/ui.svelte';
</script>

<Section title={t('security.picturesFromTheWeb')} text={t('security.manyMessagesContainPicturesThatAre')}>
  <div class="choice">
    <Radios label={t('security.picturesFromTheWeb')} value={app.settings.load_remote_images} options={[
      { value: 'ask', label: t('security.leaveThemOutUntilIAsk'), hint: t('security.aMessageWithPicturesOffersTo') },
      { value: 'contacts', label: t('security.showThemFromPeopleIKnow'), hint: t('security.thoseYouHaveSavedAsContacts') },
      { value: 'always', label: t('security.showThemAlways'), hint: t('security.newslettersAndAdvertisersLearnWhat') },
    ]} onchange={(load_remote_images) => attempt(app.save({ load_remote_images }))} />
  </div>
</Section>

<style>
  .choice { padding: 6px 0; }
</style>
