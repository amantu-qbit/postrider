<script lang="ts">
  import { sentences } from '$lib/util/format';
  import { t } from '$lib/i18n/i18n.svelte';
  import T from '$lib/i18n/T.svelte';
  // How an account connects, in a window over the page: its servers, its password, or signing in with the browser
  // once more. `Connection` knows what comes next; this shows it, with the same parts as the setup, and owns the
  // password fields, whose content is handed over with a request and is nowhere else.
  import ClientFields from '$lib/components/account/ClientFields.svelte';
  import InBrowser from '$lib/components/account/InBrowser.svelte';
  import Password from '$lib/components/account/Password.svelte';
  import Refusal from '$lib/components/account/Refusal.svelte';
  import SendingPassword from '$lib/components/account/SendingPassword.svelte';
  import ServerForm from '$lib/components/account/ServerForm.svelte';
  import Waiting from '$lib/components/account/Waiting.svelte';
  import Modal from '$lib/components/form/Modal.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import type { Account, OAuthProvider } from '$lib/ipc/client';
  import { Connection, type Mode } from '$lib/state/connection.svelte';
  import { toasts } from '$lib/state/ui.svelte';
  import { replaced } from '$lib/util/bridge';
  import { judge } from '$lib/util/certificate';
  import { checkClient, entryOf, introduce, toClient } from '$lib/util/clients';
  import { reveal } from '$lib/util/focus';
  import { providerName } from '$lib/util/provider';
  import type { Servers } from '$lib/util/servers';
  import { carry, fieldFor, noSecrets, secretLabel, secretName, type Secrets } from '$lib/util/signin';
  import { onDestroy, onMount, tick, untrack } from 'svelte';
  import CertificateForm from './CertificateForm.svelte';

  let { account, mode, onclose }: { account: Account; mode: Mode; onclose: () => void } = $props();

  let secrets: Secrets = $state({ ...noSecrets });
  // The engine often sends the same account again while this is open. What is being changed is the one that was here.
  const c = untrack(() => new Connection(account, mode, (changed) => {
    if (changed) toasts.show(mode === 'servers' ? t('accounts.serversOfNameSaved', { name: account.name }) : t('accounts.signedInToName', { name: account.name }));
    onclose();
  }));
  onDestroy(() => c.dispose());
  const { name, email, own_smtp_password: stored } = c.account;

  const stage = $derived(c.stage);
  const problem = $derived(c.problem);
  const provider = $derived(c.signIn.type === 'oauth' ? c.signIn.provider : null);
  /** It ends in the browser: there is no permission yet that is good for this. */
  const through = $derived(provider !== null && c.asks !== null);

  // ── The registration that a provider wants ──

  const registered = $derived(stage.name === 'client' ? c.browser.client(stage.provider) : null);
  const before = $derived(entryOf(registered));
  let entry = $derived(before);
  let tried = $state(false);
  async function register(of: OAuthProvider): Promise<void> {
    tried = true;
    if (Object.keys(checkClient(of, entry)).length === 0) return c.saveClient(toClient(of, entry));
    await tick();
    seek();
  }

  const dirty = $derived(c.changed || c.separate !== stored || Object.values(secrets).some(Boolean) || (stage.name === 'client' && JSON.stringify(entry) !== JSON.stringify(before)));

  const judged = $derived(stage.name === 'certificate' ? judge(stage.certificate, stage.known, secretName(c.signIn.type), replaced(stage.certificate, account.certificate_exceptions)) : null);
  const about = $derived(stage.name === 'client' ? introduce(stage.provider, registered !== null) : null);
  const title = $derived(judged?.title ?? about?.title ?? (stage.name === 'browser' ? (c.busy ? t('accounts.youAreSignedIn') : t('accounts.goOnInYourBrowser')) : stage.name === 'ask' ? t('accounts.signInToName', { name }) : mode === 'servers' ? t('accounts.serversOfName', { name }) : t('accounts.whatForName', { what: secretLabel(c.signIn), name })));

  function edit(servers: Servers): void {
    const { signIn, servers: { protocol } } = c;
    c.edit(servers);
    if (servers.protocol === protocol) carry(secrets, signIn, c.signIn);
  }

  // ── The keyboard ──

  let modal: Modal;
  let form = $state<HTMLFormElement>();
  /** What comes instead of a form that had the focus gets it: its first line, or all of it if there is something to read first. */
  const arrive = (node: HTMLFormElement) => { (node.querySelector<HTMLElement>('[autofocus]:not(:disabled)') ?? node.querySelector<HTMLElement>('.field:not(:disabled, [readonly])') ?? node).focus(); };
  // Before the window is open nothing in it can have the focus, and then the window takes the first control there is.
  onMount(() => { if (form) arrive(form); });
  /** To the field that needs attention, or to the button for trying again. */
  function seek(): void {
    const wrong = form?.querySelector<HTMLElement>('[aria-invalid=true]');
    (wrong ?? form?.querySelector<HTMLElement>('.buttons [type=submit]:not(:disabled)'))?.focus();
    const says = wrong ?? form?.querySelector('.refusal');
    if (says) reveal(says);
  }
  $effect(() => { if (c.refused > 0) void tick().then(seek); });
  // The waiting is over without an answer, because it was called off. The field it began from was out of use meanwhile.
  $effect(() => {
    if (c.busy) return () => void tick().then(() => { if (document.activeElement === document.body) form?.querySelector<HTMLElement>('.buttons [type=submit]')?.focus(); });
  });
  /** The second half of a double click on “Cancel” would close what the first half has just gone back to. */
  const cancel = (e: MouseEvent) => { if (e.detail < 2) void modal.close(); };
</script>

{#snippet b(text: string)}<b class="selectable">{text}</b>{/snippet}

{#snippet secret()}
  {#if c.asks}
    <Password label={secretLabel(c.signIn)} bind:value={secrets[fieldFor(c.signIn)]} {problem} disabled={c.busy} autofocus={mode === 'password' && !c.aboutSending}
      hint={mode === 'servers' ? t('accounts.aStoredOneIsNeverSent') : c.separate && c.asks === 'offered' ? t('accounts.leaveItEmptyToKeepThe') : null} />
  {/if}
{/snippet}
{#snippet sending()}
  <SendingPassword separate={c.separate} bind:value={secrets.sending} {problem} {stored} needed={c.needsSending} disabled={c.busy} autofocus={c.aboutSending} onseparate={(on) => c.setSeparate(on)} />
{/snippet}
{#snippet without()}<button type="button" class="btn" onclick={() => c.withoutFilters(secrets)}>{t('accounts.goOnWithoutFilters')}</button>{/snippet}
{#snippet submit(text: string, outside = false)}
  <button type="submit" class="btn primary" disabled={c.busy} aria-busy={c.busy}>{#if outside && !c.busy}<Icon name="external" size={15} />{/if}{c.busy ? t('common.oneMoment') : text}</button>
{/snippet}

<Modal bind:this={modal} {title} dirty={dirty && !c.busy} wide={mode === 'servers'} onback={() => c.back()} {onclose}>
  {#if stage.name === 'form'}
    <form bind:this={form} class="form" novalidate aria-label={title} tabindex="-1" onsubmit={(e) => { e.preventDefault(); void c.submit(secrets); }} {@attach arrive}>
      {#if mode === 'servers'}
        <ServerForm value={c.servers} onchange={edit} errors={c.errors} {problem} {without} disabled={c.busy} {secret} {sending} />
      {:else}
        {@render secret()}
        {#if c.sends}{@render sending()}{/if}
      {/if}
      {#if problem?.at === null}<Refusal {problem} actions={problem.part === 'filters' ? without : undefined} />{/if}
      {#if c.busy}<Waiting text={t('accounts.checkingTheConnection')} slow={t('accounts.thisTakesLongerThanUsualThe')} />{/if}
      <div class="buttons">
        <button type="button" class="btn quiet" onclick={cancel}>{t('common.cancel')}</button>
        {@render submit(through && provider ? t('accounts.signInWithName', { name: providerName(provider) }) : mode === 'servers' ? t('common.save') : t('accounts.signIn'), through)}
      </div>
    </form>
  {:else if stage.name === 'client' && about}
    {const of = $derived(stage.provider)}
    <form bind:this={form} class="form" novalidate aria-label={title} tabindex="-1" onsubmit={(e) => { e.preventDefault(); void register(of); }} {@attach arrive}>
      <p>{sentences(about.lead, !registered && t('accounts.withARegistrationOfYourOwn'))}</p>
      {#if problem}<Refusal {problem} />{/if}
      <ClientFields provider={of} value={entry} errors={tried ? checkClient(of, entry) : {}} autofocus disabled={c.busy} onchange={(e) => (entry = e)} />
      <div class="buttons">
        <button type="button" class="btn quiet" onclick={cancel}>{mode === 'browser' ? t('common.cancel') : t('common.back')}</button>
        {@render submit(t('accounts.saveAndSignIn'))}
      </div>
    </form>
  {:else if stage.name === 'ask'}
    {const of = $derived(stage.provider)}
    <form bind:this={form} class="form" aria-label={title} tabindex="-1" onsubmit={(e) => { e.preventDefault(); void c.openBrowser(); }} {@attach arrive}>
      {#if problem}<Refusal {problem} />{:else if stage.why}<p><b>{stage.why}</b></p>{/if}
      <p><T k="accounts.yourBrowserOpensAPageOf" values={{ provider: providerName(of), email }} {b} /></p>
      <div class="buttons">
        <button type="button" class="btn quiet" onclick={cancel}>{mode === 'browser' ? t('common.cancel') : t('common.back')}</button>
        {#if c.browser.client(of)}<button type="button" class="btn" onclick={() => c.editClient(of)}>{t('accounts.changeTheClientId')}</button>{/if}
        {@render submit(t('accounts.signInWithName', { name: providerName(of) }), true)}
      </div>
    </form>
  {:else if stage.name === 'browser'}
    {const of = $derived(stage.provider)}
    <!-- Nothing to fill in. It is a form for the buttons below it, which stay in sight like in the others. -->
    <form class="form" aria-label={title} tabindex="-1" onsubmit={(e) => e.preventDefault()} {@attach arrive}>
      {#if c.busy}
        <Waiting text={t('accounts.connectingToYourMail')} slow={t('accounts.thisTakesLongerThanUsualThe')} />
      {:else}
        <p><T k="accounts.signInThereAsAndAllow" values={{ email }} {b} /></p>
        <InBrowser name={providerName(of)} url={c.browser.url}>
          {#snippet actions()}{#if c.browser.url && c.browser.client(of)}<button type="button" class="btn quiet" onclick={() => c.editClient(of)}>{t('accounts.changeTheClientId')}</button>{/if}{/snippet}
        </InBrowser>
      {/if}
      <div class="buttons"><button type="button" class="btn quiet" onclick={cancel}>{t('common.cancel')}</button></div>
    </form>
  {:else if stage.name === 'certificate' && judged}
    {#key stage.certificate}<CertificateForm certificate={stage.certificate} judgement={judged} busy={c.busy} {problem} back={mode === 'browser' ? t('common.cancel') : t('common.back')} onback={() => modal.close()} ontrust={() => c.trust(secrets)} />{/key}
  {/if}
</Modal>

<style>
  .form { display: grid; gap: 16px; }
  .form:focus-visible { outline: none; }
  p { color: var(--text-2); line-height: 1.55; overflow-wrap: anywhere; }
  b { font-weight: 600; color: var(--text); }
  .buttons { display: flex; flex-wrap: wrap; align-items: center; justify-content: flex-end; gap: 8px; }
  .buttons > [type='submit'] { overflow-wrap: anywhere; }
</style>
