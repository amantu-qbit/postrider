<script lang="ts">
  import { engine } from '$lib/i18n/engine';
  import { t } from '$lib/i18n/i18n.svelte';
  // A key from somewhere else, as text or as a file. The password is only asked for when it is needed.
  import Field from '$lib/components/form/Field.svelte';
  import FormDialog from '$lib/components/form/FormDialog.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import IconButton from '$lib/components/IconButton.svelte';
  import SecretField from '$lib/components/SecretField.svelte';
  import { rpc, RpcError, shell, type ImportKeyRes } from '$lib/ipc/client';
  import { tick } from 'svelte';

  let { onclose, onimport }: { onclose: () => void; onimport: (found: ImportKeyRes) => void } = $props();

  let text = $state('');
  let path = $state<string | null>(null);
  let password = $state('');
  /** The answer said that it is protected. */
  let locked = $state(false);
  let error = $state<string | null>(null);
  let secret = $state<ReturnType<typeof SecretField>>();
  let choose = $state<HTMLButtonElement>();

  /** Another key, another password. */
  function changed(): void { [locked, password, error] = [false, '', null]; }
  async function pick(): Promise<void> {
    const [file] = await shell().pickFiles({ title: t('security.importAKey'), multiple: false, extensions: ['asc', 'gpg', 'pgp', 'key', 'pub', 'txt', 'pem', 'crt', 'cer', 'der', 'p12', 'pfx'] })
      .catch((e): string[] => { error = engine(RpcError.from(e).message); return []; });
    if (file === undefined) return;
    [path, text] = [file, ''];
    changed();
  }
  async function submit(): Promise<boolean | void> {
    if (path === null && text.trim() === '') { error = t('security.pasteAKeyOrChooseA'); return false; }
    if (locked && password === '') { error = t('security.enterThePassword'); return false; }
    error = null;
    try {
      const found = await rpc('keys.import', { text: path === null ? text : null, path, password: password || null });
      if (!found.keys.length) { error = t('security.thereIsAKeyInIt'); return false; }
      onimport(found);
    } catch (e) {
      if (RpcError.from(e).kind !== 'auth') throw e;
      error = locked ? t('security.thatIsNotThePasswordTry') : null;
      locked = true;
      // The form gives the focus back to the button first.
      setTimeout(() => secret?.focus());
      return false;
    }
  }
</script>

<FormDialog title={t('security.importAKey')} confirm={t('common.import')} dirty={text.trim() !== '' || path !== null} onsubmit={submit} {onclose}>
  <p>{t('security.yourOwnForExampleFromThe')}</p>
  {#if path === null}
    <Field mono rows={7} label={t('security.keyAsText')} placeholder="-----BEGIN PGP PUBLIC KEY BLOCK-----" bind:value={text} error={locked ? null : error} onchange={changed} autofocus />
    <p class="or">{t('security.orChoose')} <button bind:this={choose} type="button" class="btn" onclick={pick}><Icon name="file" size={16} />{t('security.chooseAFile')}</button></p>
  {:else}
    <div class="file"><Icon name="file" size={18} /><span class="ellipsis" title={path}>{path.split(/[\\/]/).at(-1)}</span>
      <IconButton small icon="close" label={t('security.doNotUseThisFile')} onclick={async () => { path = null; changed(); await tick(); choose?.focus(); }} /></div>
  {/if}
  {#if locked}
    <SecretField bind:this={secret} label={t('security.passwordOfTheKey')} autocomplete="off" bind:value={password} {error} hint={t('security.itIsProtectedByAPassword')} />
  {/if}
</FormDialog>

<style>
  p { color: var(--text-2); }
  .or { display: flex; align-items: center; gap: 10px; }
  .file { display: flex; align-items: center; gap: 10px; padding-block: 8px; padding-inline: 14px 8px; border: 1px solid var(--line-2); border-radius: var(--r-1); }
  .file span { flex: 1; min-width: 0; }
</style>
