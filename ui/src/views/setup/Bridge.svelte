<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  import T from '$lib/i18n/T.svelte';
  // Proton Mail. Its mail comes through a program on this computer, which is looked for at once. When it runs,
  // address and password are all that is needed; when it does not, the page waits for it.
  import Password from '$lib/components/account/Password.svelte';
  import Refusal from '$lib/components/account/Refusal.svelte';
  import Waiting from '$lib/components/account/Waiting.svelte';
  import Field from '$lib/components/form/Field.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import Notice from '$lib/components/Notice.svelte';
  import { openLink } from '$lib/state/links';
  import { INBOX, router } from '$lib/state/router.svelte';
  import type { Setup } from '$lib/state/setup.svelte';
  import { DOWNLOAD } from '$lib/util/bridge';
  import { fingerprintLines } from '$lib/util/certificate';
  import { tlsNames } from '$lib/util/servers';
  import { sentence, type Secrets } from '$lib/util/signin';
  import { tick } from 'svelte';
  import Step from './Step.svelte';
  import Way from './Way.svelte';

  let { setup, secrets = $bindable() }: { setup: Setup; secrets: Secrets } = $props();

  /** How often to look again while Bridge is not there. */
  const EVERY = 3000;
  const found = $derived(setup.bridge);
  const running = $derived(setup.bridged);
  /** It hands out mail, but nobody takes any for sending. */
  const half = $derived(running ? null : (found?.imap ?? null));
  const other = $derived(found?.other ?? null);
  const certificate = $derived(setup.acceptsBridge ? (found?.certificate ?? null) : null);
  const note = $derived(setup.note);
  const once = $derived(t('setup.ifTheAddressIsRightAs'));
  const wrong = $derived(t('setup.aPortIsANumberFrom'));
  let shown = $state(false);
  let asked = $state(false);
  const typing = $derived(asked || half !== null || setup.ports.imap !== '' || setup.ports.smtp !== '');
  let ports = $state<HTMLElement>();

  $effect(() => {
    if (running) return;
    const timer = setInterval(() => void setup.look(), EVERY);
    return () => clearInterval(timer);
  });

  function submit(e: SubmitEvent): void {
    e.preventDefault();
    if (running) void setup.submit(secrets);
    else void setup.look();
  }
  async function askPorts(): Promise<void> {
    asked = true;
    await tick();
    ports?.querySelector('input')?.focus();
  }
</script>

<Step title={t('setup.setUpProtonMail')} lead={t('setup.protonEncryptsMailInItsOwn')} onback={() => setup.back()}
  part={running ? 'running' : found ? 'missing' : 'looking'} form={running !== null && setup.email === null}>
  <form novalidate onsubmit={submit}>
    {#if running}
      <div class="there">
        <p role="status"><Icon name="check" size={16} /><span>{t('setup.protonMailBridgeIsRunning')}</span></p>
        {#if certificate}
          <p class="small">{t('setup.itHasMadeItsCertificateItself')}
            <button type="button" class="link" aria-expanded={shown} onclick={() => (shown = !shown)}>{shown ? t('setup.hideDetails') : t('common.details')}</button></p>
          {#if shown}
            <dl class="selectable">
              <dt>{t('setup.receiving')}</dt><dd>{t('setup.hostPortEncryption', { host: '127.0.0.1', port: String(running.imap.port), encryption: tlsNames[running.imap.tls] })}</dd>
              <dt>{t('setup.sending')}</dt><dd>{t('setup.hostPortEncryption', { host: '127.0.0.1', port: String(running.smtp.port), encryption: tlsNames[running.smtp.tls] })}</dd>
              <dt>{t('connection.fingerprint')}</dt><dd class="mono" title="SHA-256">{#each fingerprintLines(certificate.sha256) as line, i (i)}<span>{line}</span>{/each}</dd>
            </dl>
          {/if}
        {/if}
      </div>
      {#if setup.problem?.at === null}<Refusal problem={setup.problem} />{/if}
      <Field label={t('setup.emailAddress')} inputmode="email" autocomplete="email" placeholder="name@proton.me" disabled={setup.busy} value={setup.typed} onchange={(v) => setup.setAddress(v)}
        error={note === null ? null : note.type === 'invalid' ? t('setup.enterTheWholeAddressLikeProton') : note.type === 'exists' ? t('setup.youHaveAlreadyAddedThisAccount')
          : note.type === 'meant' ? t('setup.didYouMeanEmailOnce', { email: note.email, once }) : t('setup.domainHasNoEndingLikeCom', { domain: note.domain, once })} />
      {#if note?.type === 'exists'}
        {const { account } = $derived(note)}
        <div><button type="button" class="btn" onclick={() => router.openView({ ...INBOX, account_id: account.id })}>{t('setup.openItsInbox')}</button></div>
      {:else if note?.type === 'meant'}
        {const { email } = $derived(note)}
        <div><button type="button" class="btn" onclick={() => { setup.setAddress(email); void setup.submit(secrets); }}>{t('setup.yesUseThat')}</button></div>
      {/if}
      <Password label={t('setup.passwordFromBridge')} bind:value={secrets.password} problem={setup.problem} autofocus disabled={setup.busy}
        hint={t('setup.itIsNotThePasswordHint')} />
      {#if setup.busy}<Waiting text={t('setup.connectingToProtonMailBridge')} slow={t('setup.thisTakesLongerBridge')} />{/if}
      <div class="buttons">
        <button class="btn primary" disabled={setup.busy}>{setup.busy ? t('setup.signingIn') : t('setup.signIn')}</button>
        {#if setup.busy}<button type="button" class="btn" onclick={() => setup.cancel()}>{t('common.cancel')}</button>{/if}
      </div>
    {:else if !found}
      <Waiting text={t('setup.lookingForProtonMailBridge')} />
    {:else}
      <div role="status"><Notice icon="info">
        {#if setup.bridgeError}<T k="setup.postriderCouldNotLookFor" values={{ why: sentence(setup.bridgeError.message) }} />
        {:else if half}<T k="setup.itsPortForSendingWasNot" />
        {:else if other}{#if other.name}<T k="setup.nameAnswersOnPort" values={{ name: other.name, port: String(other.port) }} />{:else}<T k="setup.anotherProgramAnswersOnPort" values={{ port: String(other.port) }} />{/if}
        {:else}<T k="setup.bridgeIsNotRunningStartIt" />{/if}
      </Notice></div>
      {#if !half}<p>{t('setup.bridgeIsAProgramFromProton')}</p>{/if}
      {#if typing}
        <div class="ports" bind:this={ports}>
          <Field label={t('setup.imapPort')} inputmode="numeric" placeholder="1143" value={setup.ports.imap} error={setup.badPorts.imap ? wrong : null} onchange={(imap) => setup.setPorts({ ...setup.ports, imap })} />
          <Field label={t('setup.smtpPort')} inputmode="numeric" placeholder="1025" value={setup.ports.smtp} error={setup.badPorts.smtp ? wrong : null} onchange={(smtp) => setup.setPorts({ ...setup.ports, smtp })} />
        </div>
      {/if}
      <div class="buttons">
        {#if !half}<button type="button" class="btn primary" onclick={() => openLink(DOWNLOAD)}><Icon name="external" size={15} />{t('setup.getProtonMailBridge')}</button>{/if}
        <button class={['btn', { primary: half }]}>{t('setup.lookAgain')}</button>
        {#if !typing}<button type="button" class="btn quiet" onclick={askPorts}>{t('setup.bridgeUsesOtherPorts')}</button>{/if}
      </div>
    {/if}
  </form>

  <section><Way title={t('setup.chooseTheServersYourself')} note={t('setup.forAnotherProgramOrForSettings')} disabled={setup.busy} onclick={() => setup.byHand()} /></section>
</Step>

<style>
  form { display: grid; gap: 14px; }
  p { color: var(--text-2); line-height: 1.55; overflow-wrap: anywhere; }
  .there { display: grid; gap: 6px; padding: 12px 14px; border-radius: var(--r-2); background: var(--sunken); }
  .there p[role] { display: flex; align-items: flex-start; gap: 8px; color: var(--text); font-weight: 600; }
  .there p[role] > :global(svg) { flex: none; margin-top: 3px; color: var(--accent); }
  .small { font-size: 12.5px; }
  .link { color: var(--accent); font-weight: 600; }
  .link:hover { text-decoration: underline; }
  dl { display: grid; grid-template-columns: max-content minmax(0, 1fr); gap: 5px 16px; margin: 4px 0 0; font-size: 12.5px; }
  dt { color: var(--text-2); }
  dd { margin: 0; overflow-wrap: anywhere; }
  .mono { font: 12px/1.6 var(--mono); }
  .mono span { display: block; }
  .ports { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 12px; }
  .buttons { display: flex; flex-wrap: wrap; gap: 8px; }
  section { display: grid; margin-top: 6px; padding-top: 10px; border-top: 1px solid var(--line); }
</style>
