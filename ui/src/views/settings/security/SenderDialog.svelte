<script lang="ts">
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

<FormDialog title="Add a sender" confirm="Add" dirty={text.trim() !== ''} onsubmit={add} {onclose}>
  <Field label="Address or domain" inputmode="email" bind:value={text} autofocus placeholder="someone@example.com or example.com"
    error={tried && !valid ? (text.trim() ? 'This is neither an address nor a domain.' : 'Enter an address or a domain.') : null}
    hint={domain ? `Everyone whose address ends with @${domain}.` : null} />
  <Radios label="What to do" value={what} options={[
    { value: 'block', label: 'Block', hint: 'Their mail goes to Spam.' },
    { value: 'pictures', label: 'Always show pictures', hint: 'They can tell from it that you opened a message, and when.' },
  ]} onchange={(v) => (what = v)} />
</FormDialog>
