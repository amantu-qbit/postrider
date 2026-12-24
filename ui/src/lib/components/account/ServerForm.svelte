<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // The connection of an account: protocol, servers, and how to sign in. It shows `value` and reports every
  // change as a whole. Defaults, dependencies between fields and what is wrong are in `util/servers.ts`.
  //
  //   <ServerForm value={servers} onchange={(v) => (servers = v)} errors={check(servers)} />
  //
  // Passwords belong to whoever uses the form. It only keeps the places for their fields.
  import type { Snippet } from 'svelte';
  import { canFilter, hostOf, protocolNames, sendsItself, settle, signInKey, signInOf, signIns, usesSmtp, withProtocol, withUsername, type Errors, type Protocol, type Servers } from '$lib/util/servers';
  import Choices from '../form/Choices.svelte';
  import Field from '../form/Field.svelte';
  import SelectField from '../form/SelectField.svelte';
  import Toggle from '../form/Toggle.svelte';
  import type { Problem } from '$lib/util/signin';
  import Blame from './Blame.svelte';
  import ServerFields from './ServerFields.svelte';

  interface Props {
    value: Servers;
    onchange: (value: Servers) => void;
    /** By field: what `check` finds, and what the servers said. */
    errors?: Errors;
    /** What a server said, with all there is to say about it. Shown below its field, if it is about one of these. */
    problem?: Problem | null;
    /** What can be done about a server for filters that does not work, besides correcting it. */
    without?: Snippet;
    disabled?: boolean;
    /** The field for the password. Shown where one is asked for. */
    secret?: Snippet;
    /** The field for a password of its own for sending, or the way to ask for one. */
    sending?: Snippet;
  }
  let { value: v, onchange, errors = {}, problem = null, without, disabled = false, secret, sending }: Props = $props();
  const uid = $props.id();
  /** Whether the address of the service is what the problem is about. */
  const blamed = $derived(problem?.at === 'incoming.url' ? problem : null);

  const about: Record<Protocol, string> = {
    get imap() { return t('connection.mailStaysOnTheServerAnd'); },
    get pop3() { return t('connection.mailIsCopiedToThisComputer'); },
    get jmap() { return t('connection.theSuccessorOfImapForExample'); },
    get graph() { return t('connection.forOutlookComAndMicrosoft365'); },
    get ews() { return t('connection.forCompanyServersWithExchangeWeb'); },
  };
  const protocols = (['imap', 'pop3', 'jmap', 'graph', 'ews'] as const).map((value) => ({ value, label: protocolNames[value] }));
  const ways: Record<string, string> = {
    get password() { return t('connection.passwordOrAppPassword'); }, get api_token() { return t('connection.apiToken'); }, get google() { return t('connection.googleInTheBrowser'); }, get microsoft() { return t('connection.microsoftInTheBrowser'); },
    get fastmail() { return t('connection.fastmailInTheBrowser'); }, get custom() { return t('connection.anotherProviderInTheBrowser'); },
  };
  const keep = [
    { value: 'until_deleted', get label() { return t('connection.untilIDeleteItHere'); } }, { value: 'days', get label() { return t('connection.forSomeDays'); } }, { value: 'not', get label() { return t('connection.notAtAllRemoveItOnce'); } },
  ] as const;

  const signIn = $derived(signInOf(v));
  const options = $derived(signIns[v.protocol].map((s) => ({ value: signInKey(s), label: ways[signInKey(s)]! })));
  const oauth = $derived(signIn.type === 'oauth');

  const set = (change: Partial<Servers>) => onchange({ ...v, ...change });
  function leave(): void {
    const tidy = settle(v);
    if (JSON.stringify(tidy) !== JSON.stringify(v)) onchange(tidy);
  }
</script>

<fieldset {disabled}>
  <legend class="visually-hidden">{t('connection.servers')}</legend>
  <section aria-labelledby="receiving">
    <h2 id="receiving">{t('connection.receivingMail')}</h2>
    <div class="protocol">
      <Choices label={t('connection.protocol')} value={v.protocol} options={protocols} {disabled} onchange={(p) => onchange(withProtocol(v, p))} />
      <p>{about[v.protocol]}</p>
    </div>

    {#if v.protocol === 'imap' || v.protocol === 'pop3'}
      {const kind = $derived(v.protocol)}
      <ServerFields {kind} part="incoming" value={v[kind]} username={v.username} {errors} {problem} {oauth} onchange={(e) => set({ [kind]: e })} onusername={(name) => onchange(withUsername(v, name))} onleave={leave} />
    {:else if v.protocol === 'jmap' || v.protocol === 'ews'}
      {const kind = $derived(v.protocol)}
      <Field label={t('connection.addressOfTheService')} inputmode="url" value={v[kind]} placeholder="https://mail.example.com{kind === 'ews' ? '/EWS/Exchange.asmx' : ''}" error={blamed ? null : errors['incoming.url']} blamedby={blamed ? uid : undefined} hint={blamed ? null : t('connection.theNameOfTheServerIs')} onchange={(url) => set({ [kind]: url })} onleave={leave} />
      {#if blamed}<Blame id={uid} problem={blamed} />{/if}
      <Field label={t('common.userName')} value={v.username} autocomplete="username" error={errors['incoming.username']} hint={kind === 'ews' ? t('connection.theAddressOrDomainName') : null} onchange={(name) => onchange(withUsername(v, name))} />
    {/if}

    {#if options.length > 1}
      <SelectField label={t('connection.signInWith')} value={signInKey(signIn)} {options} onchange={(key) => set({ signIn: signIns[v.protocol].find((s) => signInKey(s) === key)! })} />
    {/if}
    {#if signIn.type === 'oauth' && signIn.provider.type === 'custom'}
      <Field label={t('connection.addressOfTheSignInService')} inputmode="url" value={v.issuer} placeholder="https://login.example.com" error={errors.issuer} hint={hostOf(v.issuer) ? t('connection.yourBrowserOpensAPageOf', { host: hostOf(v.issuer) }) : t('connection.yourBrowserOpensAPageThere')} onchange={(issuer) => set({ issuer })} onleave={leave} />
    {/if}
    {#if !oauth}{@render secret?.()}{/if}

    {#if v.protocol === 'pop3'}
      <div class={['keep', { days: v.keep === 'days' }]}>
        <SelectField label={t('connection.mailStaysOnTheServer')} value={v.keep} options={keep} hint={v.keep === 'not' ? t('connection.itThenExistsOnlyOnThis') : null} onchange={(k) => set({ keep: k })} />
        {#if v.keep === 'days'}<Field label={t('connection.days')} inputmode="numeric" value={v.days} error={errors['incoming.days']} onchange={(days) => set({ days })} />{/if}
      </div>
    {/if}
  </section>

  <section aria-labelledby="sending">
    <h2 id="sending">{t('connection.sendingMail')}</h2>
    {#if v.protocol === 'graph'}
      <p>{t('connection.mailIsSentThroughMicrosoftGraph')}</p>
    {:else if sendsItself(v.protocol)}
      <Toggle label={t('connection.sendThroughTheSameService')} hint={t('connection.switchItOffToSendThrough')} checked={!v.separate} {disabled} onchange={(same) => set({ separate: !same })} />
    {/if}
    {#if usesSmtp(v)}
      <ServerFields kind="smtp" part="outgoing" value={v.smtp} username={v.smtpUsername} {errors} {problem} {oauth} onchange={(smtp) => set({ smtp })} onusername={(smtpUsername) => set({ smtpUsername })} onleave={leave} />
      {#if !oauth && v.smtpUsername.trim()}{@render sending?.()}{/if}
    {/if}
  </section>

  {#if canFilter(v)}
    <section aria-labelledby="filters">
      <h2 id="filters">{t('connection.filtersOnTheServer')}</h2>
      <Toggle label={t('connection.letTheServerFilterMailAnd')} hint={t('connection.withManagesieveFiltersAndTheOut')} checked={v.filters} {disabled} onchange={(filters) => onchange(settle({ ...v, filters }))} />
      {#if v.filters}
        <ServerFields kind="sieve" part="filters" value={v.sieve} username={v.sieveUsername} {errors} {problem} actions={without} {oauth} onchange={(sieve) => set({ sieve })} onusername={(sieveUsername) => set({ sieveUsername })} onleave={leave} />
      {/if}
    </section>
  {/if}
</fieldset>

<style>
  fieldset { display: grid; gap: 26px; min-width: 0; margin: 0; padding: 0; border: 0; }
  section { display: grid; gap: 14px; min-width: 0; }
  h2 { font-size: 15px; font-weight: 650; }
  p { max-width: 62ch; font-size: 12.5px; line-height: 1.45; color: var(--text-3); }
  .protocol { display: grid; justify-items: start; gap: 6px; }
  .keep { display: grid; gap: 12px; }
  .days { grid-template-columns: minmax(0, 1fr) 108px; }
</style>
