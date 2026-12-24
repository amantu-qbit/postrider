<script lang="ts">
  // Showing the calendars of a mail account, or of a server that has only those. An account mostly needs one click,
  // because it is signed in already. Its password goes to no other server before the user has seen which one that is.
  import { engine } from '$lib/i18n/engine';
  import { t } from '$lib/i18n/i18n.svelte';
  import T from '$lib/i18n/T.svelte';
  import { secretName } from '$lib/util/signin';
  import CertificateForm from '../../../views/settings/accounts/CertificateForm.svelte';
  import { rpc, RpcError, type CalendarOffer, type CalendarSource, type CertificateProblem } from '$lib/ipc/client';
  import { cal } from '$lib/state/calendar.svelte';
  import { BrowserSignIn } from '$lib/state/oauth.svelte';
  import { router } from '$lib/state/router.svelte';
  import { toasts } from '$lib/state/ui.svelte';
  import { judge } from '$lib/util/certificate';
  import { providerName } from '$lib/util/provider';
  import { onDestroy, untrack } from 'svelte';
  import InBrowser from '../account/InBrowser.svelte';
  import Waiting from '../account/Waiting.svelte';
  import Failure from '../form/Failure.svelte';
  import Field from '../form/Field.svelte';
  import Modal from '../form/Modal.svelte';
  import Icon from '../Icon.svelte';
  import SecretField from '../SecretField.svelte';

  /** `account_id`: the one that was asked for. `null`: a server that is entered here. */
  let { account_id }: { account_id: number | null } = $props();

  type Step = { at: 'account' } | { at: 'host'; host: string } | { at: 'browser'; name: string } | { at: 'server' } | { at: 'certificate'; certificate: CertificateProblem; again: () => Promise<void>; from: Step };
  let step = $state.raw<Step>(untrack(() => ({ at: account_id === null ? 'server' : 'account' })));
  let offer = $state.raw<CalendarOffer | null>(untrack(() => cal.info?.offers.find((o) => o.account_id === account_id) ?? null));
  let busy = $state(false);
  let error = $state.raw<RpcError | null>(null);
  const browser = new BrowserSignIn();
  let gone = false;
  onDestroy(() => { gone = true; browser.cancel(); });

  let server = $state({ url: '', username: '', name: '' });
  let password = $state('');
  let tried = $state(false);
  const wrong = $derived({ url: server.url.trim() ? null : t('calendar.enterTheAddressOfTheServer'), username: server.username.trim() ? null : t('calendar.enterYourUserName'), password: password ? null : t('calendar.enterYourPassword') });
  const dirty = $derived(!busy && step.at === 'server' && !!(server.url || server.username || password));

  /** Does something that ends with calendars being shown. A certificate that proves nothing is looked at first. */
  async function run(work: () => Promise<CalendarSource | null>): Promise<void> {
    if (busy) return;
    busy = true;
    error = null;
    const from = step;
    try {
      const source = await work();
      if (source) {
        await cal.loadInfo();
        if (gone) return;
        toasts.show(t('calendar.calendarsAreShownNow', { name: source.name }));
        cal.connecting = null;
      }
    } catch (e) {
      if (gone) return;
      const x = RpcError.from(e);
      if (x.kind === 'cancelled') step = { at: 'account' };
      else if (x.certificate) step = { at: 'certificate', certificate: x.certificate, again: () => run(work), from: from.at === 'certificate' ? from.from : from };
      else { error = x; if (from.at === 'browser') step = { at: 'account' }; }
    } finally {
      busy = false;
    }
  }
  const connect = (confirmed_host: string | null, oauth_flow: string | null = null) => rpc('calendars.connect', { account_id: offer!.account_id, confirmed_host, oauth_flow });

  const begin = () => run(async () => {
    let now = offer!;
    if (now.access.type === 'unknown') {
      now = await rpc('calendars.look', { account_id: now.account_id });
      if (gone) return null;
      offer = now;
    }
    const { access } = now;
    if (access.type === 'ready') return connect(null);
    if (access.type === 'elsewhere') step = { at: 'host', host: access.host };
    else if (access.type === 'browser' && access.available) {
      step = { at: 'browser', name: providerName(access.provider) };
      const flow = await browser.startCalendars(now.account_id);
      return gone ? null : connect(null, flow);
    } else if (access.type === 'unknown') looked = true;
    return null;
  });
  let looked = $state(false);
  const agree = (host: string) => run(() => connect(host));
  async function add(): Promise<void> {
    tried = true;
    if (Object.values(wrong).some(Boolean)) return;
    const { url, username, name } = server;
    await run(() => rpc('calendars.add_server', { url: url.trim(), username: username.trim(), name: name.trim(), password }));
  }
  async function trust(certificate: CertificateProblem, again: () => Promise<void>): Promise<void> {
    busy = true;
    try {
      await rpc('accounts.trust_certificate', { host: certificate.host, port: certificate.port, sha256: certificate.sha256, trusted: true });
    } catch (e) {
      error = RpcError.from(e);
      return;
    } finally {
      busy = false;
    }
    await again();
  }
  /** One step back within the window. */
  function back(): boolean {
    if (step.at === 'browser') { browser.cancel(); step = { at: 'account' }; return true; }
    if (step.at === 'certificate') { step = step.from.at === 'browser' ? { at: 'account' } : step.from; return true; }
    if (step.at === 'host' || (step.at === 'server' && offer)) { step = { at: 'account' }; error = null; return true; }
    return false;
  }
  const manual = () => { error = null; server.username ||= offer?.name ?? ''; step = { at: 'server' }; };
  const judged = $derived(step.at === 'certificate' ? judge(step.certificate, null, secretName('password')) : null);
  const title = $derived(judged?.title ?? { account: t('calendar.showYourCalendars'), host: t('calendar.isThisTheRightServer'), browser: t('accounts.goOnInYourBrowser'), server: t('calendar.addACalendarServer'), certificate: '' }[step.at]);
  const close = () => (cal.connecting = null);
  let modal: Modal;
</script>

{#snippet own(text: string)}<b class="selectable">{text}</b>{/snippet}
<Modal bind:this={modal} {title} {dirty} onback={back} onclose={close}>
  {#if step.at === 'certificate' && judged}
    {const { certificate, again } = $derived(step)}
    {#key certificate}<CertificateForm {certificate} judgement={judged} {busy} back={t('common.back')} onback={() => modal.close()} ontrust={() => trust(certificate, again)} />{/key}
  {:else if step.at === 'server'}
    <form novalidate onsubmit={(e) => { e.preventDefault(); void add(); }}>
      <p>{t('calendar.forEveryServerWithCalDav')}</p>
      <Field label={t('connection.server')} inputmode="url" placeholder="cloud.example.com" bind:value={server.url} error={tried ? wrong.url : null} autofocus disabled={busy} mono />
      <Field label={t('common.userName')} autocomplete="username" bind:value={server.username} error={tried ? wrong.username : null} disabled={busy} />
      <SecretField label={t('common.password')} bind:value={password} error={tried ? wrong.password : null} disabled={busy} hint={t('calendar.passwordForThisApp')} />
      <Field label={t('common.name')} placeholder={t('calendar.asItIsToBeCalled')} bind:value={server.name} disabled={busy} hint={t('calendar.youCanLeaveThisEmpty')} />
      {#if error}<Failure {error} />{/if}
      {#if busy}<Waiting text={t('calendar.lookingForYourCalendars')} slow={t('accounts.thisTakesLongerThanUsualThe')} />{/if}
      <div class="buttons">
        <button type="button" class="btn quiet" onclick={() => modal.close()}>{offer ? t('common.back') : t('common.cancel')}</button>
        <button type="submit" class="btn primary" disabled={busy}>{t('common.add')}</button>
      </div>
    </form>
  {:else if step.at === 'host'}
    {const { host } = $derived(step)}
    <form onsubmit={(e) => { e.preventDefault(); void agree(host); }}>
      <p><T k="calendar.calendarsSeemToBeAt" values={{ name: offer?.name, host }} name={own} host={own} /></p>
      <p>{t('calendar.goOnIfYouKnowThisServer')}</p>
      {#if error}<Failure {error} />{/if}
      {#if busy}<Waiting text={t('calendar.lookingForYourCalendars')} slow={t('accounts.thisTakesLongerThanUsualThe')} />{/if}
      <div class="buttons">
        <button type="button" class="btn quiet" onclick={() => modal.close()}>{t('common.back')}</button>
        <button type="submit" class="btn primary" disabled={busy}>{t('calendar.signInThere')}</button>
      </div>
    </form>
  {:else if step.at === 'browser'}
    <div class="form">
      {#if browser.url || !browser.opened}
        <p><T k="calendar.signInThereAsAndAllow" values={{ name: offer?.name }} name={own} /></p>
        <InBrowser name={step.name} url={browser.url} />
      {:else}<Waiting text={t('calendar.lookingForYourCalendars')} slow={t('accounts.thisTakesLongerThanUsualThe')} />{/if}
      <div class="buttons"><button type="button" class="btn quiet" onclick={() => modal.close()}>{t('common.cancel')}</button></div>
    </div>
  {:else if offer}
    {const { access, name } = $derived(offer)}
    <form onsubmit={(e) => { e.preventDefault(); void begin(); }}>
      {#if access.type === 'none'}
        <p>{engine(access.reason)}</p>
      {:else if looked}
        <p><T k="calendar.noCalendarsWereFoundFor" values={{ name }} name={own} /></p>
      {:else if access.type === 'browser' && !access.available}
        <p>{t('calendar.onlyLetsRegisteredAppsIn', { provider: providerName(access.provider) })}</p>
      {:else if access.type === 'browser'}
        <p><T k="calendar.yourBrowserOpensAPage" values={{ provider: providerName(access.provider), name }} name={own} /></p>
      {:else}
        <p><T k="calendar.calendarsAreShownHere" values={{ name }} name={own} /></p>
      {/if}
      {#if error}<Failure {error} />{/if}
      {#if busy}<Waiting text={t('calendar.lookingForYourCalendars')} slow={t('accounts.thisTakesLongerThanUsualThe')} />{/if}
      <div class="buttons">
        <button type="button" class="btn quiet start" onclick={manual} disabled={busy}>{t('calendar.enterAnotherServer')}</button>
        <button type="button" class="btn quiet" onclick={() => modal.close()}>{t('common.cancel')}</button>
        {#if access.type === 'browser' && !access.available}<button type="button" class="btn primary" onclick={() => { close(); router.settings('security'); }}>{t('calendar.openTheSettings')}</button>
        {:else if access.type !== 'none' && !looked}<button type="submit" class="btn primary" disabled={busy}>{#if access.type === 'browser'}<Icon name="external" size={15} />{t('calendar.openTheBrowser')}{:else}{t('calendar.showTheCalendars')}{/if}</button>{/if}
      </div>
    </form>
  {/if}
</Modal>

<style>
  form, .form { display: grid; gap: 16px; }
  p { color: var(--text-2); line-height: 1.55; overflow-wrap: anywhere; }
  b { font-weight: 600; color: var(--text); }
  .buttons { display: flex; flex-wrap: wrap; align-items: center; justify-content: flex-end; gap: 8px; }
  .start { margin-inline-end: auto; }
</style>
