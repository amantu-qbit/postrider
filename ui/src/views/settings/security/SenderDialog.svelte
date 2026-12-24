<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // A decision about a sender, or about everyone at a domain, without having a message from them at hand.
  import Field from '$lib/components/form/Field.svelte';
  import FormDialog from '$lib/components/form/FormDialog.svelte';
  import Radios from '$lib/components/form/Radios.svelte';
  import { rpc } from '$lib/ipc/client';
  import { isAddress } from '$lib/util/address';

  let { onclose, onadd }: { onclose: () => void; onadd: () => void } = $props();
  let text = $state('');
  let what = $state<'block' | 'pictures'>('block');
  let tried = $state(false);

  /** `example.com` can only mean everyone there. */
  const sender = $derived.by(() => { const t = text.trim().toLowerCase(); return t !== '' && !t.includes('@') ? `@${t}` : t; });
  const domain = $derived(/^@[^\s@.]+(\.[^\s@.]+)+$/.test(sender) ? sender.slice(1) : null);
  const valid = $derived(domain !== null || isAddress(sender));

  async function add(): Promise<boolean | void> {
    tried = true;
    if (!valid) return false;
    if (what === 'block') await rpc('senders.block', { sender, blocked: true });
    else await rpc('senders.trust', { sender, allow_images: true });
    onadd();
  }
</script>

<FormDialog title={t('security.addASender')} confirm={t('common.add')} dirty={text.trim() !== ''} onsubmit={add} {onclose}>
  <Field label={t('security.addressOrDomain')} inputmode="email" bind:value={text} autofocus placeholder={t('security.someoneExampleComOrExampleCom')}
    error={tried && !valid ? (text.trim() ? t('security.thisIsNeitherAnAddressNor') : t('security.enterAnAddressOrADomain')) : null}
    hint={domain ? t('security.everyoneWhoseAddressEndsWithDomain', { domain }) : null} />
  <Radios label={t('security.whatToDo')} value={what} options={[
    { value: 'block', label: t('common.block'), hint: t('security.theirMailGoesToSpam') },
    { value: 'pictures', label: t('security.alwaysShowPictures'), hint: t('security.theyCanTellFromItThat') },
  ]} onchange={(v) => (what = v)} />
</FormDialog>
