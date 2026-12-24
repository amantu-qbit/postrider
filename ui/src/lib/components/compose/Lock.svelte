<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // Shows what protects the message on its way, and lets the user decide about it.
  import type { OpenDraft } from '$lib/state/draft.svelte';
  import Icon from '../Icon.svelte';
  import type { IconName } from '../icons.gen';
  import Popover from '../Popover.svelte';
  import ProtectionPanel from './ProtectionPanel.svelte';

  let { entry }: { entry: OpenDraft } = $props();
  let button = $state.raw<HTMLButtonElement>();
  let open = $state(false);
  export function show(): void { open = true; }

  const now = $derived.by((): { icon: IconName; text: string; tone: string } => {
    const { encrypt, sign } = entry.draft;
    if (entry.protection.blocked) return { icon: encrypt ? 'lock' : 'shield', text: encrypt ? t('compose.cannotBeEncryptedYet') : t('compose.cannotBeSignedYet'), tone: 'warn' };
    if (encrypt) return { icon: 'lock', text: sign ? t('compose.encryptedAndSigned') : t('compose.encrypted'), tone: 'good' };
    return sign ? { icon: 'shield', text: t('compose.signed'), tone: 'plain' } : { icon: 'unlock', text: t('compose.notEncrypted'), tone: 'off' };
  });
</script>

<button bind:this={button} type="button" class={now.tone} aria-label={t('compose.securityText', { text: now.text })} title={now.text} aria-haspopup="dialog" aria-expanded={open} onclick={() => (open = !open)}>
  <Icon name={now.icon} size={18} />{#if now.tone !== 'off'}<span>{now.text}</span>{/if}
</button>
{#if open && button}
  <Popover anchor={button} side="above" label={t('compose.securityOfThisMessage')} onclose={() => (open = false)}><ProtectionPanel {entry} onclose={() => (open = false)} /></Popover>
{/if}

<style>
  button { display: flex; align-items: center; justify-content: center; gap: 6px; flex: none; min-width: 34px; height: 34px; padding: 0 8px; border-radius: var(--r-2); color: var(--text-2); font-size: 12.5px; font-weight: 600; white-space: nowrap; }
  button:hover { background: var(--hover); }
  button[aria-expanded='true'] { background: var(--press); }
  .good { color: var(--ok); }
  .warn { color: var(--warn); }
  @container composer (max-width: 560px) { span { display: none; } }
</style>
