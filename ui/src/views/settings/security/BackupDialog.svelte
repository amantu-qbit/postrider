<script lang="ts">
  import { engine } from '$lib/i18n/engine';
  import { t } from '$lib/i18n/i18n.svelte';
  // The private part of a key in a file, protected by a passphrase of its own.
  import Failure from '$lib/components/form/Failure.svelte';
  import Modal from '$lib/components/form/Modal.svelte';
  import NewPassphrase from '$lib/components/NewPassphrase.svelte';
  import { rpc, RpcError, shell, type Key } from '$lib/ipc/client';
  import { toasts } from '$lib/state/ui.svelte';
  import { fileName, ownerOf } from '$lib/util/keys';
  import { onDestroy, untrack } from 'svelte';

  let { key, onclose, onsaved }: { key: Key; onclose: () => void; onsaved: (k: Key) => void } = $props();
  // The window can be left while the file is being written, and must know until the end which key it is about.
  const k = untrack(() => key);
  let gone = false;
  onDestroy(() => (gone = true));
  let busy = $state(false);
  let error = $state.raw<RpcError | null>(null);
  let window: Modal;
  let dirty = $state(false);
  const look = (e: Event & { currentTarget: HTMLElement }) => (dirty = [...e.currentTarget.querySelectorAll('input')].some((i) => i.value !== ''));

  async function save(password: string): Promise<void> {
    [busy, error] = [true, null];
    try {
      const path = await shell().pickSave({ title: t('security.saveABackupOfYourKey'), name: fileName(k, true) });
      if (path === null) return;
      await rpc('keys.export', { fingerprint: k.fingerprint, private: true, password, path });
      onsaved(k);
      toasts.show(t('security.backupSavedAsAt', { at: path.split(/[\\/]/).at(-1) }));
      if (!gone) onclose();
    } catch (e) {
      error = RpcError.from(e);
      if (gone) toasts.error({ ...error, message: t('security.theBackupOfYourKeyWas', { message: engine(error.message) }) });
    } finally {
      busy = false;
    }
  }
</script>

<Modal bind:this={window} title={t('security.saveABackupOfYourKey')} dirty={dirty && !busy} {onclose}>
  <div oninput={look}>
    <p>{t('security.ifThisDeviceIsLostMail', { email: k.emails[0] ?? ownerOf(k) })}</p>
    <p>{t('security.chooseAPassphraseThatProtectsThe')}</p>
    <NewPassphrase confirm={busy ? t('common.oneMoment') : t('security.chooseWhereToSave')} {busy} onchoose={save} oncancel={() => window.close()} />
    <Failure {error} />
  </div>
</Modal>

<style>
  div { display: grid; gap: 14px; }
  div > :global(.notice) { margin: 0; }
  p { color: var(--text-2); }
</style>
