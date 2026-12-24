// The account setup: which step is shown, and what an answer leads to.
//
//   address ── looking ─┬─ signin ─┬── hosts, browser, certificate ── details ── choices
//                       ├─ client ─┤   (if there is something to ask)          (first start)
//                       ├─ lost    │
//                       ├─ bridge ─┤   (for Proton; also from the address at once)
//                       └─ manual ─┘   from every step before the account exists
//
// Passwords only pass through, as arguments. They are in the field and in the request, nowhere else, and
// `forget` tells the owner of the fields when they have to go from there as well.
//
// While an answer is waited for, the user can go back or cancel. `#run` tells whether an answer still
// belongs to what is on the screen: it has to be looked at after every `await`, before anything else is
// sent or shown.
import {
  RpcError,
  type Account, type AccountConfig, type BridgeSearch, type Candidate, type CertificateProblem, type OAuthClient, type OAuthProvider, type SignIn,
} from '$lib/ipc/client';
import { domainOf, isShort, meantDomain, nameFrom, readAddress, sameAddress } from '$lib/util/address';
import { PROTON, configFor, isOwn, leadsToBridge, replaced, serversFor } from '$lib/util/bridge';
import { sameProvider } from '$lib/util/provider';
import { blank, canonicalHost, check, configWithUsername, fromConfigs, hostOf, nameWithAddress, serversOf, settle, signInOf, toConfig, withAddress, withOneUsername, withUsername, type Errors, type Servers } from '$lib/util/servers';
import { cleanSecret, cleanSending, explain, explainOAuth, fieldFor, secrets as names, sentence, wantsClient, type Problem, type Secrets } from '$lib/util/signin';
import { app } from './app.svelte';
import { BrowserSignIn, engine, type Engine } from './oauth.svelte';
import { router } from './router.svelte';
import { toasts } from './ui.svelte';

export type Step =
  | { name: 'address' }
  | { name: 'looking' }
  /** Nobody knows the domain (`null`), or nobody could be asked. */
  | { name: 'lost'; error: RpcError | null }
  | { name: 'signin' }
  | { name: 'manual' }
  /** Proton Mail, through the program on this computer. */
  | { name: 'bridge' }
  /** The provider wants a registration that this build does not have. */
  | { name: 'client'; provider: OAuthProvider }
  | { name: 'hosts'; hosts: readonly string[] }
  | { name: 'browser' }
  /** `known`: the same certificate, accepted a moment ago for another port or another server. */
  | { name: 'certificate'; certificate: CertificateProblem; known: CertificateProblem | null }
  | { name: 'details'; account: Account }
  | { name: 'choices' };

/** Something about the address itself. `meant` and `short` are questions: sent once more, it is meant like this. */
export type Note = { type: 'invalid' } | { type: 'exists'; account: Account } | { type: 'meant'; email: string } | { type: 'short'; domain: string };

export interface Backend extends Engine {
  accounts(): readonly Account[];
  /** An account was added, or not, after the user had gone on to something else. */
  late(email: string, error: RpcError | null): void;
  /** Something else went wrong after the page was left. */
  complain(error: unknown): void;
}
const real: Backend = {
  ...engine,
  accounts: () => app.accounts,
  late: (email, error) => {
    if (error) toasts.error(new RpcError({ ...error, message: `${email} was not added. ${sentence(error.message)}` }));
    // Its owner has not seen the page about the name and the colour.
    else toasts.show(`${email} was added`, { action: { label: 'Settings', run: () => router.settings('accounts') } });
  },
  complain: (error) => toasts.error(error),
};

/**
 * What was typed so far, without passwords, to go on with later. After everything was erased the next
 * start is a first one again, and what was typed before does not belong there.
 */
export interface Draft {
  first: boolean;
  typed: string;
  username: string | null;
  servers: Servers | null;
  /** What the servers and the user name were typed for. The address may have been changed since. */
  about: string;
  domain: string;
  hosts: Hosts;
}
/**
 * Every host that discovery has named, with the domains it may be used for without a question: because it is
 * vouched for there, or because the user has confirmed it. Any other host in a form was typed there.
 */
type Hosts = Map<string, Set<string>>;

export interface Options {
  /** The very first start, which ends with a few choices. */
  first: boolean;
  draft?: Draft | null;
  /** Empty the password fields: they have served, or belong to something else now. */
  forget: () => void;
  /** The setup is over. `null` if no account was added in it. */
  finish: (account: Account | null) => void;
}

type Form = 'signin' | 'manual' | 'bridge';

export class Setup {
  step = $state.raw<Step>({ name: 'address' });
  /** What the address field contains. */
  typed = $state('');
  readonly email = $derived(readAddress(this.typed));
  note = $state.raw<Note | null>(null);

  /** The latest answer of discovery. In the form, the address can be changed afterwards. */
  #found = $state.raw<{ email: string; provider: string; candidates: readonly Candidate[] } | null>(null);
  /** What was found out about the address there is now. */
  readonly #valid = $derived(this.#found?.email === this.email ? this.#found : null);
  readonly provider = $derived(this.#valid?.provider ?? '');
  readonly candidates = $derived(this.#valid?.candidates ?? []);
  /** By its place, because a client id that is entered changes the candidates themselves. */
  #chosen = $state(-1);
  readonly candidate = $derived(this.candidates[this.#chosen] ?? null);
  /** A user name that was typed instead of the one that was found. */
  username = $state<string | null>(null);
  /** There is a line for it. Most people sign in with their address and need not be asked. */
  named = $state(false);

  /** The form for setting up by hand. */
  servers = $state.raw<Servers>(blank());
  /** It was sent once, so what is missing may be pointed out. */
  tried = $state(false);

  /** What was found where Proton Mail Bridge listens. `null` until there is an answer. */
  bridge = $state.raw<BridgeSearch | null>(null);
  /** Why nobody could look. */
  bridgeError = $state.raw<RpcError | null>(null);
  /** Ports that were typed, because Bridge has others than usual. */
  ports = $state.raw<{ imap: string; smtp: string }>({ imap: '', smtp: '' });
  readonly badPorts = $derived({ imap: !isPort(this.ports.imap), smtp: !isPort(this.ports.smtp) });
  /** It answers for receiving and for sending, so only the password is missing. */
  readonly bridged = $derived(this.bridge?.imap && this.bridge.smtp ? { imap: this.bridge.imap, smtp: this.bridge.smtp } : null);

  problem = $state.raw<Problem | null>(null);
  /** Goes up whenever something was refused: the focus has to go there, even if it is the same thing again. */
  refused = $state(0);
  busy = $state(false);
  /** Sending has a password of its own. */
  separate = $state(false);
  /** The accounts that were added since the setup was opened. */
  added = $state.raw<readonly Account[]>([]);
  /** How the new account presents itself, to others and here: first as it was added, then what the user makes of it. */
  name = $state('');
  color = $state('');
  readonly browser: BrowserSignIn;

  #form = $state<Form>('signin');
  /** How the form that is being filled in signs in. */
  readonly signIn: SignIn = $derived(this.#form === 'manual' ? signInOf(this.servers) : (this.candidate?.config.sign_in ?? { type: 'password' }));
  /** By field, for `ServerForm`. No encryption is pointed out at once, everything else after the first try. */
  readonly errors: Errors = $derived.by(() => {
    const all = check(this.servers);
    const shown: Errors = this.tried ? { ...all } : {};
    for (const f of ['incoming.tls', 'outgoing.tls', 'filters.tls'] as const) if (all[f]) shown[f] = all[f];
    const { at, text } = this.problem ?? { at: null, text: '' };
    if (at && at !== 'password' && at !== 'smtp_password') shown[at] = text;
    return shown;
  });

  #b: Backend;
  #options: Options;
  #gone = false;
  #over = false;
  /** Answers to anything but the latest question are of no interest. */
  #run = 0;
  /** The question that the user has called off. */
  #calledOff = 0;
  #trail: { step: Step; chosen: number }[] = [];
  /** The address the form is about. */
  #about = '';
  /** The domain that the passwords and the user name were typed for. */
  #domain = '';
  /** An address that was questioned, and is meant all the same if it comes once more. */
  #questioned = '';
  /** The form contains something that was typed. */
  #edited = false;
  #hosts: Hosts = new Map();
  /** Certificates the user has accepted, by fingerprint. */
  #accepted = new Map<string, CertificateProblem>();
  /** The latest search for Bridge, and whether it is still running. */
  #search = 0;
  searching = $state(false);
  /** `false` once the user has gone on without them. */
  #filters = true;

  constructor(options: Options, backend: Backend = real) {
    this.#options = options;
    this.#b = backend;
    this.browser = new BrowserSignIn(backend);
    const { first, draft } = options;
    // Closed last time after an account was added, but before the choices.
    if (first && backend.accounts().length > 0) this.step = { name: 'choices' };
    else if (draft?.first === first && !backend.accounts().some((a) => sameAddress(a.email, draft.typed))) {
      this.typed = draft.typed;
      this.username = draft.username;
      this.named = draft.username !== null;
      this.servers = draft.servers ?? blank(draft.about);
      this.#edited = draft.servers !== null;
      this.#about = draft.about;
      this.#domain = draft.domain;
      this.#hosts = draft.hosts;
    }
  }

  /** `null` if there is nothing to go on with, because it is finished or was called off. */
  get draft(): Draft | null {
    const { name } = this.step;
    if (this.#over || name === 'details' || name === 'choices' || !this.typed.trim()) return null;
    return { first: this.first, typed: this.typed, username: this.username, servers: this.#edited ? this.servers : null, about: this.#about, domain: this.#domain, hosts: this.#hosts };
  }

  get first(): boolean {
    return this.#options.first;
  }
  get #domainNow(): string {
    return this.email ? domainOf(this.email) : '';
  }
  get canGoBack(): boolean {
    const { name } = this.step;
    return name !== 'details' && name !== 'choices' && ((name !== 'address' && name !== 'lost') || this.#b.accounts().length > 0);
  }
  /** An answer is on its way that one can also do without. */
  get waiting(): boolean {
    return this.busy && this.step.name !== 'details';
  }
  /** The client id the user has entered for a provider. */
  client(provider: OAuthProvider): OAuthClient | null {
    return this.browser.client(provider);
  }

  // ── The address ──

  setAddress(text: string): void {
    const before = this.email ?? this.typed.trim();
    this.typed = text;
    this.note = null;
    // What was not found was another address.
    if (this.step.name === 'lost') this.step = { name: 'address' };
    if (this.step.name === 'bridge' && this.problem?.at === 'password') this.problem = null;
    if (this.step.name !== 'manual') return;
    this.#about = this.email ?? text.trim();
    this.servers = withAddress(this.servers, before, this.#about);
    this.#follow(before, this.#about);
  }

  /** Goes on from the address. */
  async start(): Promise<void> {
    if (this.step.name === 'looking') return;
    const email = this.#address();
    if (!email) return;
    this.#turnTo(email);
    const run = ++this.#run;
    this.step = { name: 'looking' };
    try {
      const found = await this.#b.call('accounts.discover', { email });
      if (run !== this.#run) return;
      this.#found = { ...found, email };
      this.#chosen = -1;
      this.#learn(found.candidates);
      this.step = { name: 'address' };
      this.#trail = [];
      if (this.#best) this.choose(this.#best);
      else this.step = { name: 'lost', error: null };
    } catch (e) {
      if (run !== this.#run) return;
      const error = RpcError.from(e);
      // The engine is the better judge of what is an address.
      if (error.kind !== 'invalid') return void (this.step = { name: 'lost', error });
      this.step = { name: 'address' };
      this.note = { type: 'invalid' };
      this.refused++;
    }
  }

  /** The address if one can go on with it. Otherwise `note` says what is wrong, or asks. */
  #address(): string | null {
    const { email } = this;
    const domain = email ? domainOf(email) : '';
    const account = email ? this.#b.accounts().find((a) => sameAddress(a.email, email)) : undefined;
    const meant = meantDomain(domain);
    this.note = !email ? { type: 'invalid' }
      : account ? { type: 'exists', account }
      : email === this.#questioned ? null
      : meant ? { type: 'meant', email: `${email.slice(0, email.lastIndexOf('@'))}@${meant}` }
      : isShort(email) ? { type: 'short', domain } : null;
    if (!this.note) return email;
    this.#questioned = email ?? '';
    this.refused++;
    return null;
  }

  /**
   * What is known belongs to one address. With another it starts anew. What was typed stays as long as
   * the domain is the same: then it was the address that had a typing error.
   */
  #turnTo(email: string): void {
    if (!this.#valid) {
      this.#chosen = -1;
      this.browser.giveBack();
    }
    this.#checkDomain();
    if (email === this.#about) return;
    this.#edited &&= domainOf(email) === domainOf(this.#about);
    this.servers = this.#edited ? withAddress(this.servers, this.#about, email) : blank(email);
    this.#follow(this.#about, email);
    this.#about = email;
  }
  /** A password that was typed for one provider must not turn up on the page of another. */
  #checkDomain(): void {
    if (this.#domain && this.#domain !== this.#domainNow) {
      this.username = null;
      this.named = this.separate = this.tried = false;
      this.#filters = true;
      this.#options.forget();
    }
    this.#domain = this.#domainNow;
  }
  /** A user name that was typed goes with the address if it was the same. */
  #follow(before: string, email: string): void {
    if (this.username) this.username = nameWithAddress(this.username, before, email);
  }

  // ── Ways to sign in ──

  /** The first way that works without preparation. */
  get #best(): Candidate | undefined {
    return this.candidates.find((c) => !c.needs_client_id) ?? this.candidates[0];
  }

  choose(candidate: Candidate): void {
    const { sign_in } = candidate.config;
    if (leadsToBridge(this.provider, candidate)) {
      this.toBridge();
      this.#chosen = this.candidates.indexOf(candidate);
      return;
    }
    this.#go(candidate.needs_client_id && sign_in.type === 'oauth' ? { name: 'client', provider: sign_in.provider } : { name: 'signin' });
    this.#chosen = this.candidates.indexOf(candidate);
    this.#form = 'signin';
  }

  // ── Proton Mail Bridge ──

  /** Proton Mail, whether an address was entered or not. */
  toBridge(): void {
    if (this.step.name === 'bridge') return;
    this.#turnTo(this.email ?? this.typed.trim());
    this.#go({ name: 'bridge' });
    this.#form = 'bridge';
    this.note = null;
    this.bridge = null;
    void this.look();
  }
  /** Looks whether Bridge is there. The page does so again and again until it is. */
  async look(): Promise<void> {
    if (this.searching || this.busy || this.step.name !== 'bridge' || this.badPorts.imap || this.badPorts.smtp) return;
    const search = ++this.#search;
    const port = (text: string) => (text.trim() ? Number(text) : null);
    this.searching = true;
    let [found, error]: [BridgeSearch | null, RpcError | null] = [null, null];
    try { found = await this.#b.call('accounts.find_bridge', { imap_port: port(this.ports.imap), smtp_port: port(this.ports.smtp) }); } catch (e) { error = RpcError.from(e); }
    if (search !== this.#search) return;
    this.searching = false;
    this.bridge = found ?? { imap: null, smtp: null, certificate: null, other: null };
    this.bridgeError = error;
    // It was about a program that is gone. What stands there now says more.
    if (!this.bridged && this.step.name === 'bridge') this.problem = null;
  }
  setPorts(ports: { imap: string; smtp: string }): void {
    this.ports = ports;
    // An answer about others is of no use any more.
    this.#search++;
    this.searching = false;
  }
  /** The certificate that was accepted before for the program that shows this one now. */
  replaced(c: CertificateProblem): CertificateProblem | null {
    return replaced(c, this.#b.accounts().flatMap((a) => a.certificate_exceptions));
  }
  /** Accepting it is a part of this step: Bridge has made it itself, and nothing else was accepted there before. */
  get acceptsBridge(): boolean {
    const c = this.bridge?.certificate;
    return c != null && isOwn(c) && this.replaced(c) === null;
  }

  /** What is typed as the user name counts for every way to sign in. An empty line means the one that was found. */
  setUsername(name: string): void {
    this.username = name;
    if (this.#edited && name.trim()) this.servers = withUsername(this.servers, name.trim());
  }

  byHand(): void {
    if (this.step.name === 'manual') return;
    const { problem } = this;
    this.#turnTo(this.email ?? this.typed.trim());
    if (!this.#edited && this.step.name === 'bridge') this.servers = serversFor(this.#about, this.bridge);
    else if (!this.#edited) {
      const first = this.candidate ?? this.#best;
      const all = first ? [first, ...this.candidates.filter((c) => c !== first)] : [];
      this.servers = fromConfigs(all.map((c) => c.config), this.#about);
      if (this.username?.trim()) this.servers = withOneUsername(this.servers, this.username.trim());
    }
    if (!this.#filters) this.servers = { ...this.servers, filters: false };
    this.#go({ name: 'manual' });
    this.#form = 'manual';
    this.note = null;
    // Coming from an error, the form opens at the field it is about.
    if (problem?.at) this.#refuse(problem);
  }

  edit(servers: Servers): void {
    if (servers.username !== this.servers.username) {
      this.username = servers.username;
      this.named = true;
    }
    // Switched on again, they are wanted.
    if (servers.filters) this.#filters = true;
    this.servers = servers;
    this.#edited = true;
    const at = this.problem?.at;
    if (at && at !== 'password' && at !== 'smtp_password') this.problem = null;
  }

  /** Look at the client id again, in case the provider objects to it. */
  editClient(provider: OAuthProvider): void {
    this.#go({ name: 'client', provider });
  }

  async saveClient(client: OAuthClient, secrets: Secrets): Promise<void> {
    if (this.busy) return;
    const run = this.#wait();
    try {
      await this.browser.saveClient(client);
    } catch (e) {
      if (run === this.#run) this.#refuse(plain(RpcError.from(e).message));
      return;
    }
    const ready = (c: Candidate) => (c.config.sign_in.type === 'oauth' && sameProvider(c.config.sign_in.provider, client.provider) ? { ...c, needs_client_id: false } : c);
    this.#found &&= { ...this.#found, candidates: this.#found.candidates.map(ready) };
    if (run !== this.#run) return;
    this.busy = false;
    // The step before may be the very form that comes next.
    const last = this.#trail.at(-1);
    if (last?.step.name === this.#form && last.chosen === this.#chosen) this.#trail.pop();
    this.step = { name: this.#form };
    await this.submit(secrets);
  }

  // ── Signing in ──

  /** Sign in with the form that is shown, after whatever has to be asked before. */
  async submit(secrets: Secrets): Promise<void> {
    if (this.busy) return;
    const manual = this.#form === 'manual';
    const bridge = this.#form === 'bridge';
    this.problem = null;
    if (manual) {
      this.servers = settle(this.servers);
      this.tried = true;
    }
    const config = this.#config();
    if (!config) return;
    const missing = config.sign_in.type !== 'oauth' && !secrets[fieldFor(config.sign_in)];
    if (missing) this.#refuse(plain(`Enter the ${names[config.sign_in.type]}.`, 'password'));
    // Everything that is missing is pointed out at once.
    const known = !(manual || bridge) || this.#address() !== null;
    if (manual && Object.keys(check(this.servers)).length > 0) return void this.refused++;
    if (missing || !known || !this.email) return;
    this.#domain = this.#domainNow;
    if (bridge) return this.#throughBridge(config, secrets);
    const hosts = this.#doubtful(config);
    if (hosts.length > 0) {
      this.step = { name: 'hosts', hosts };
      return;
    }
    await this.#signIn(config, secrets);
  }

  async #throughBridge(config: AccountConfig, secrets: Secrets): Promise<void> {
    const certificate = this.bridge?.certificate;
    if (certificate && !this.acceptsBridge) {
      this.step = { name: 'certificate', certificate, known: this.#accepted.get(certificate.sha256) ?? null };
      return;
    }
    if (certificate && !(await this.#accept(certificate))) return;
    // It is copied, and nothing that Bridge makes begins or ends with a space.
    await this.#signIn(config, { ...secrets, password: secrets.password.trim() });
  }

  async confirmHosts(secrets: Secrets): Promise<void> {
    if (this.step.name !== 'hosts') return;
    for (const h of this.step.hosts) this.#name(h, true);
    this.step = { name: this.#form };
    await this.submit(secrets);
  }

  /** Accept the certificate that is shown, for this server and from now on, and go on with it. */
  async trust(secrets: Secrets): Promise<void> {
    const config = this.#config();
    if (this.busy || this.step.name !== 'certificate' || !this.step.certificate.can_trust || !config) return;
    if (await this.#accept(this.step.certificate)) await this.#signIn(config, secrets);
  }
  /** Whether it is accepted now, and still wanted. */
  async #accept(certificate: CertificateProblem): Promise<boolean> {
    const exception = { host: certificate.host, port: certificate.port, sha256: certificate.sha256 };
    const run = this.#wait();
    try {
      await this.#b.call('accounts.trust_certificate', { ...exception, trusted: true });
    } catch (e) {
      if (run === this.#run) this.#refuse(plain(RpcError.from(e).message));
      return false;
    }
    // Whoever has gone back does not want it any more.
    if (run !== this.#run) {
      this.#b.call('accounts.trust_certificate', { ...exception, trusted: false }).catch(() => {});
      return false;
    }
    this.#accepted.set(certificate.sha256, certificate);
    if (this.bridge?.certificate?.sha256 === certificate.sha256) this.bridge = { ...this.bridge, certificate: null };
    return true;
  }

  /** Go on without filters on the server, if that is the one that refuses. */
  async withoutFilters(secrets: Secrets): Promise<void> {
    this.#filters = false;
    this.servers = { ...this.servers, filters: false };
    await this.submit(secrets);
  }

  #config(): AccountConfig | null {
    if (this.#form === 'manual') return toConfig(this.servers);
    if (this.#form === 'bridge') return this.bridged && configFor(this.email ?? '', this.bridged.imap, this.bridged.smtp);
    let config = this.candidate?.config ?? null;
    if (config && this.username?.trim()) config = configWithUsername(config, this.username.trim());
    return config && !this.#filters ? { ...config, sieve: null } : config;
  }

  /** Hosts that nobody with any authority has named for this domain, and that the user has not confirmed yet. */
  #doubtful(config: AccountConfig): string[] {
    // What discovery doubts about its own proposal counts, even if this form does not know where it is used.
    const hosts = this.#form === 'signin' ? (this.candidate?.unverified_hosts ?? []).map(canonicalHost) : this.#hostsOf(config).filter((h) => this.#hosts.has(h));
    return [...new Set(hosts)].filter((h) => !this.#hosts.get(h)?.has(this.#domainNow));
  }
  /**
   * Remembers where hosts come from. In the form they outlive the candidates, and what was found for one
   * domain says nothing about another that is entered there.
   */
  #learn(candidates: readonly Candidate[]): void {
    const doubtful = new Set(candidates.flatMap((c) => c.unverified_hosts.map(canonicalHost)));
    for (const h of [...doubtful, ...candidates.flatMap((c) => this.#hostsOf(c.config))]) this.#name(h, !doubtful.has(h));
  }
  /** `agreed`: for the domain of the address there is now. */
  #name(host: string, agreed: boolean): void {
    const domains = this.#hosts.get(host) ?? new Set();
    if (agreed) domains.add(this.#domainNow);
    this.#hosts.set(host, domains);
  }
  #hostsOf(config: AccountConfig): string[] {
    const { sign_in } = config;
    const issuer = sign_in.type === 'oauth' && sign_in.provider.type === 'custom' ? hostOf(sign_in.provider.issuer) : null;
    return [...new Set([...serversOf(config), ...(issuer ? [issuer] : [])].map(canonicalHost))];
  }

  async #signIn(config: AccountConfig, secrets: Secrets): Promise<void> {
    if (config.sign_in.type !== 'oauth') return this.#add(config, secrets, null);
    const kept = this.browser.take(this.email!, config);
    if (kept) return this.#add(config, secrets, kept, true);
    this.browser.giveBack();
    const { provider } = config.sign_in;
    const run = ++this.#run;
    this.busy = false;
    this.step = { name: 'browser' };
    const register = () => {
      this.step = { name: this.#form };
      this.#go({ name: 'client', provider });
    };
    try {
      const stranger = await this.browser.isStranger(provider);
      if (run !== this.#run) return;
      if (stranger) return register();
      const flow = await this.browser.start(this.email!, config);
      if (run === this.#run) await this.#add(config, secrets, flow);
    } catch (e) {
      if (run !== this.#run) return;
      const error = RpcError.from(e);
      const { opened } = this.browser;
      // Whether a service that somebody entered wants a registration, only the attempt can tell.
      if (!opened && !this.client(provider) && wantsClient(error)) return register();
      this.step = { name: this.#form };
      this.#refuse(explainOAuth(error, provider, opened));
    }
  }

  /** `kept`: the permission is from an earlier attempt. */
  async #add(config: AccountConfig, secrets: Secrets, flow: string | null, kept = false): Promise<void> {
    const email = this.email!;
    const run = this.#wait();
    const { sign_in } = config;
    const sending = flow === null && this.separate && config.outgoing.protocol === 'smtp' ? cleanSending(sign_in, secrets.sending) : '';
    let account: Account;
    try {
      account = await this.#b.call('accounts.add', {
        email, config, oauth_flow: flow, password: flow === null ? cleanSecret(sign_in, secrets[fieldFor(sign_in)]) : null, smtp_password: sending || null,
        // What the account is called, not its owner. The address will do until the user prefers something else.
        name: email,
        // The next page shows the name that others see, and the colour. They hold even if nobody gets there.
        display_name: this.#b.accounts().map(ownerOf).find(Boolean) ?? nameFrom(email), color: null,
      });
    } catch (e) {
      const error = RpcError.from(e);
      const current = run === this.#run;
      if (flow !== null && current) this.browser.failed(flow, email, config, error);
      else if (flow !== null) this.browser.giveBack(flow);
      // One that was kept may be too old by now. Then the browser is asked again, as if there had been none.
      if (current && kept && (error.kind === 'not_found' || error.kind === 'state_expired')) return this.#signIn(config, secrets);
      if (current) this.#failed(error, config, sending !== '');
      else if (this.#gone && run !== this.#calledOff) this.#b.late(email, error);
      return;
    }
    this.browser.giveBack();
    this.added = [...this.added, account];
    // The user may have gone back in the meantime. It is still the account they are setting up, or no longer.
    if (this.#gone || (run !== this.#run && this.email !== email)) return this.#b.late(email, null);
    this.#stop();
    this.#options.forget();
    this.name = ownerOf(account);
    this.color = account.color;
    this.step = { name: 'details', account };
  }

  #failed(error: RpcError, config: AccountConfig, separate: boolean): void {
    this.busy = false;
    if (error.kind === 'certificate' && error.certificate) {
      this.step = { name: 'certificate', certificate: error.certificate, known: this.#accepted.get(error.certificate.sha256) ?? null };
      return;
    }
    this.step = { name: this.#form };
    if (this.#form === 'bridge') return this.#failedAtBridge(error, config);
    const problem = explain(error, config, separate);
    if (problem.at === 'smtp_password') this.separate = true;
    // It may be the name that is wrong. An app password is only ever used with the address.
    if (problem.at === 'password' && config.sign_in.type === 'password') this.named = true;
    this.#refuse(problem);
  }

  #failedAtBridge(error: RpcError, config: AccountConfig): void {
    const problem = explain(error, config);
    if (error.kind === 'auth') {
      return this.#refuse({
        ...problem, at: 'password', text: `${PROTON} did not accept this password.`,
        reasons: ['It is not the password of your Proton account. Copy the one that Bridge shows for this address, under “Mailbox details”.'],
      });
    }
    // There are no fields here for a port or a kind of encryption.
    this.#refuse({ ...problem, at: null });
    // It may have been closed, or have other ports now.
    if (error.kind === 'network' || error.kind === 'timeout' || error.kind === 'protocol' || error.kind === 'tls_required') void this.look();
  }

  // ── After the account exists ──

  /** Saves how the account presents itself, and goes on. */
  async save(next: 'on' | 'another'): Promise<void> {
    if (this.busy || this.step.name !== 'details') return;
    const { account } = this.step;
    this.busy = true;
    this.problem = null;
    try {
      await this.#present(account);
    } catch (e) {
      if (this.#gone) this.#b.complain(e);
      else this.#refuse(plain(RpcError.from(e).message));
      return;
    }
    this.busy = false;
    if (this.#gone) return;
    if (next === 'another') {
      this.typed = '';
      this.#turnTo('');
      this.#trail = [];
      this.step = { name: 'address' };
    } else if (this.first) this.step = { name: 'choices' };
    else this.finish(account);
  }

  async #present(added: Account): Promise<void> {
    // The list may be behind, or ahead because half of it was saved before something went wrong.
    const account = this.#b.accounts().find((a) => a.id === added.id) ?? added;
    const identity = defaultOf(account);
    const [name, color] = [this.name.trim(), this.color];
    if (identity && identity.name !== name) await this.#b.call('identities.save', { ...identity, name });
    if (account.color !== color) await this.#b.call('accounts.update', { account_id: account.id, color, name: null, enabled: null, position: null, config: null, password: null, smtp_password: null, oauth_flow: null });
  }

  finish(account = this.added.at(-1) ?? null): void {
    // The page is still there for a moment. The second click of a double click would go back once more.
    if (this.#over) return;
    this.#over = true;
    this.#options.finish(account);
  }

  // ── Moving about ──

  /** One step back, or out of the setup. Whatever was typed stays. */
  back(): void {
    const { name } = this.step;
    if (!this.canGoBack) return;
    if (name === 'address' || name === 'lost') {
      if (this.first) this.step = { name: 'choices' };
      else this.finish();
      return;
    }
    this.#callOff();
    this.problem = null;
    if (name === 'hosts' || name === 'browser' || name === 'certificate') {
      this.step = { name: this.#form };
      return;
    }
    if (name === 'manual' || name === 'bridge') {
      // The ways to sign in were found for another address than the form has now. Bridge serves any.
      if (!this.#valid) this.#trail = this.#trail.filter((x) => x.step.name === 'address' || x.step.name === 'bridge');
      this.#checkDomain();
    }
    const before = this.#trail.pop() ?? { step: { name: 'address' }, chosen: -1 };
    this.#chosen = before.chosen;
    this.step = before.step;
    if (before.step.name === 'signin' || before.step.name === 'manual' || before.step.name === 'bridge') this.#form = before.step.name;
  }

  /** Stop waiting, and stay at the form. It may be too late for the engine; then the account is shown. */
  cancel(): void {
    if (!this.waiting) return;
    this.#callOff();
    if (this.step.name === 'browser' || this.step.name === 'certificate') this.step = { name: this.#form };
  }

  /** The setup is no longer shown. */
  dispose(): void {
    const { step } = this;
    this.#gone = true;
    // Whoever goes on through the sidebar has seen the proposals and left them as they are. One that is
    // being saved reports for itself.
    if (step.name === 'details' && !this.#over && !this.busy) this.#present(step.account).catch((e) => this.#b.complain(e));
    // An account that is being added is still wanted, and there will be word of it. A search serves nobody else.
    if (step.name === 'looking') this.#callOff();
    else this.#stop();
    this.browser.giveBack();
  }

  #go(step: Step): void {
    const { name } = this.step;
    this.#callOff();
    this.problem = null;
    this.#trail.push({ step: name === 'looking' || name === 'lost' ? { name: 'address' } : this.step, chosen: this.#chosen });
    this.step = step;
  }
  /** The beginning of a wait. Returns what `#run` has to be when it is over for the answer to matter. */
  #wait(): number {
    this.busy = true;
    this.problem = null;
    return ++this.#run;
  }
  #stop(): void {
    this.#run++;
    this.busy = false;
    this.browser.cancel();
  }
  /** Nobody waits for the answer any more, so the engine has to stop as well: otherwise it would add an account that nobody wants. */
  #callOff(): void {
    if (this.busy || this.step.name === 'looking') {
      this.#calledOff = this.#run;
      void this.#b.call('accounts.cancel_setup', {}).catch(() => {});
    }
    this.#stop();
  }
  #refuse(problem: Problem): void {
    this.busy = false;
    this.problem = problem;
    this.refused++;
  }
}

/** An empty line means the usual one. */
const isPort = (text: string): boolean => /^\s*$/.test(text) || (/^\s*\d{1,5}\s*$/.test(text) && Number(text) >= 1 && Number(text) <= 65535);

const plain = (text: string, at: Problem['at'] = null): Problem => ({ kind: 'invalid', part: 'incoming', at, text: sentence(text), reasons: [], detail: null });

const defaultOf = (a: Account) => a.identities.find((i) => i.is_default) ?? a.identities[0];
/** The name of the person behind an account. Until somebody enters one, it may be the address. */
const ownerOf = (a: Account): string => {
  const name = defaultOf(a)?.name.trim() ?? '';
  return sameAddress(name, a.email) ? '' : name;
};
