<script lang="ts">
  import Radios from '$lib/components/form/Radios.svelte';
  import Section from '$lib/components/form/Section.svelte';
  import { app } from '$lib/state/app.svelte';
  import { attempt } from '$lib/state/ui.svelte';
</script>

<Section title="Pictures from the web" text="Many messages contain pictures that are fetched from the web. Whoever sent the message learns from this that you opened it, when, and roughly where you are. Encrypted messages never fetch anything, whatever you choose here.">
  <div class="choice">
    <Radios label="Pictures from the web" value={app.settings.load_remote_images} options={[
      { value: 'ask', label: 'Leave them out until I ask', hint: 'A message with pictures offers to show them, once or always for this sender.' },
      { value: 'contacts', label: 'Show them from people I know', hint: 'Those you have saved as contacts or written to, unless your mail server doubts that the message really comes from them.' },
      { value: 'always', label: 'Show them always', hint: 'Newsletters and advertisers learn what you read.' },
    ]} onchange={(load_remote_images) => attempt(app.save({ load_remote_images }))} />
  </div>
</Section>

<style>
  .choice { padding: 6px 0; }
</style>
