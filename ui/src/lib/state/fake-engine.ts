// An engine for the unit tests of whatever talks to one through `Engine`. Answers are prepared per method,
// first come first served. `hold` keeps the next ones back until `release`.
import type { Account, AccountConfig, ApiError, AppEvent, Method, OAuthClient, OAuthProviderInfo, ServerConfig, SignIn } from '$lib/ipc/client';
import type { Engine } from './oauth.svelte';

export class FakeEngine implements Engine {
  own: OAuthClient[] = [];
  /** Whom this build is registered with. */
  known: OAuthProviderInfo['provider']['type'][] = ['google', 'microsoft'];
  calls: { method: Method; params: unknown }[] = [];
  /** All calls, or those of one method. */
  hold: boolean | Method = false;
  #failures = new Map<Method, ApiError[]>();
  #held: (() => void)[] = [];
  #listeners = new Set<(e: AppEvent) => void>();
  #flows = 0;

  /** The answers of one kind of engine. `undefined` leaves them to this one. */
  protected reply(_method: Method, _params: unknown): unknown { return undefined; }

  async #turn(method: Method): Promise<void> {
    if (this.hold === true || this.hold === method) await new Promise<void>((go) => this.#held.push(go));
    const failure = this.#failures.get(method)?.shift();
    if (failure) throw failure;
  }
  call = (async (method: Method, params: unknown) => {
    this.calls.push({ method, params: structuredClone(params) });
    await this.#turn(method);
    const reply = this.reply(method, params);
    if (reply !== undefined) return reply;
    if (method === 'accounts.oauth_providers') return (['google', 'microsoft'] as const).map((type): OAuthProviderInfo => ({ provider: { type }, name: type, available: this.known.includes(type), redirect_uri: null, guide_url: null }));
    if (method === 'accounts.oauth_start') return { flow: `f${++this.#flows}`, auth_url: `https://login.example/${this.#flows}` };
    return {};
  }) as Engine['call'];
  on = (l: (e: AppEvent) => void) => { this.#listeners.add(l); return () => void this.#listeners.delete(l); };
  clients = () => this.own;
  saveClients = async (c: OAuthClient[]) => { await this.#turn('settings.set'); this.own = c; };

  fail(method: Method, ...errors: ApiError[]): void { this.#failures.set(method, errors); }
  answer(flow: string, error: ApiError | null = null): void { for (const l of [...this.#listeners]) l({ type: 'oauth', flow, error }); }
  release(): void { this.hold = false; for (const go of this.#held.splice(0)) go(); }
  sent<T>(method: Method): T[] { return this.calls.filter((c) => c.method === method).map((c) => c.params as T); }
}

export const err = (kind: ApiError['kind'], more: Partial<ApiError> = {}): ApiError => ({ kind, message: `(${kind})`, ...more });
/** Until everything that needs no answer has happened. */
export const settled = () => new Promise((r) => setTimeout(r));

export const me = 'robin@okafor.example';
const server = (host: string, port: number): ServerConfig => ({ host, port, tls: 'implicit', username: me, auth: 'auto' });
/** The usual account, with filters on the server. */
export const imap = (sign_in: SignIn = { type: 'password' }, host = 'okafor.example'): AccountConfig => ({
  incoming: { protocol: 'imap', server: server(`imap.${host}`, 993) }, outgoing: { protocol: 'smtp', server: server(`smtp.${host}`, 465) }, sieve: { ...server(`imap.${host}`, 4190), tls: 'start_tls' }, sign_in,
});
export const account = (id: number, email = me, config = imap()): Account => ({
  id, email, name: email, color: '#3a6fb0', config, own_smtp_password: false, enabled: true, position: id, only_here: 0, certificate_exceptions: [], caps: {} as Account['caps'],
  identities: [{ id: id * 10, account_id: id, name: '', email, reply_to: null, signature_html: '', is_default: true, pgp_key: null, smime_cert: null, sign_by_default: false, encrypt_when_possible: false }],
});
