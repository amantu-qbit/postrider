// What to say when signing in fails, and next to which field. The engine's `message` is in plain words as
// well, but it does not know what is on the screen. The server's own words are for those who ask for them.
import { t } from '$lib/i18n/i18n.svelte';
import type { AccountConfig, ApiError, OAuthProvider, ServerPart, SignIn } from '$lib/ipc/client';
import { engine } from '$lib/i18n/engine';
import { sentences } from './format';
import { providerName } from './provider';
import { canonicalHost, hostOf, isLoopback, otherWay, protocolNames, serverOf, tlsNames, type Field, type Kind } from './servers';

export interface Problem {
  kind: ApiError['kind'];
  part: ServerPart;
  /** The control it belongs to, or `null` if it is about none of them. */
  at: Field | 'password' | 'smtp_password' | null;
  text: string;
  /** What it usually is, likeliest first. */
  reasons: string[];
  /** What engine and server said, as far as the text does not repeat it. */
  detail: string | null;
}

/** What has to be entered, as it is called within a sentence. */
export const secretName = (type: SignIn['type']): string => ({
  password: t('connection.passwordWithin'), app_password: t('connection.appPasswordWithin'), api_token: t('connection.apiTokenWithin'), oauth: t('connection.signInWithin'),
})[type];
/** What has to be entered, as the name of its field. */
export const secretLabel = (s: SignIn): string => ({ password: t('common.password'), app_password: t('connection.appPassword'), api_token: t('connection.apiToken'), oauth: t('connection.signIn') })[s.type];
/** What to say while it is missing. */
export const secretMissing = (s: SignIn): string => ({ password: t('connection.enterThePassword'), app_password: t('connection.enterTheAppPassword'), api_token: t('connection.enterTheApiToken'), oauth: '' })[s.type];

/**
 * What the password fields contain. A token is of no use as a password and has a field of its own: many
 * providers show it only once, so it has to survive a look at another way to sign in.
 */
export interface Secrets { password: string; token: string; sending: string }
export const noSecrets: Readonly<Secrets> = { password: '', token: '', sending: '' };
export const fieldFor = (s: SignIn): 'password' | 'token' => (s.type === 'api_token' ? 'token' : 'password');
/** Whoever has entered a token and only then says that it is one need not enter it again. */
export function carry(secrets: Secrets, before: SignIn, now: SignIn): void {
  const [from, to] = [fieldFor(before), fieldFor(now)];
  if (from !== to && !secrets[to]) secrets[to] = secrets[from];
}

/** App passwords and tokens are often shown in groups, and copied with the spaces between them. A password is left as it is. */
export const cleanSecret = (s: SignIn, text: string): string => (s.type === 'app_password' || s.type === 'api_token' ? text.replace(/\s+/g, '') : text);
/** The password for sending: next to a token it is an ordinary one, in which every space counts. */
export const cleanSending = (s: SignIn, text: string): string => (s.type === 'app_password' ? cleanSecret(s, text) : text);

/** The engine's messages are headlines without a full stop, and here they stand between other sentences. In the language of the user. */
export function sentence(text: string): string {
  const said = engine(text.trim());
  return said === '' || /[.!?…:。！？।؟۔]$/.test(said) ? said : t('app.fullStop', { sentence: said });
}

/** `separate`: a password of its own was entered for sending. */
export function explain(e: ApiError, config: AccountConfig, separate = false): Problem {
  const part = e.server ?? 'incoming';
  const { incoming, outgoing, sign_in } = config;
  const host = serverOf(config, part) ?? (sign_in.type === 'oauth' ? providerName(sign_in.provider) : t('connection.theServer'));
  // Where one name stands for both, the name alone does not say which one refused.
  const who = part === 'incoming' ? host : part === 'outgoing' ? t('connection.hostTheServerForSending', { host }) : t('connection.hostTheServerForFilters', { host });
  const protocol = protocolNames[incoming.protocol];
  const viaUrl = part !== 'filters' && (incoming.protocol === 'jmap' || incoming.protocol === 'ews') && (part === 'incoming' || outgoing.protocol === 'same_as_incoming');
  const server = part === 'filters' ? config.sieve : part === 'outgoing' ? (outgoing.protocol === 'smtp' ? outgoing.server : null) : 'server' in incoming ? incoming.server : null;
  const expected = part === 'filters' ? 'ManageSieve' : part === 'outgoing' && !viaUrl ? 'SMTP' : protocol;
  const kind: Kind = part === 'filters' ? 'sieve' : part === 'outgoing' ? 'smtp' : incoming.protocol === 'pop3' ? 'pop3' : 'imap';
  const port = server && String(server.port);
  const field = (f: 'host' | 'port' | 'tls' | 'auth'): Problem['at'] => (viaUrl ? 'incoming.url' : server ? `${part}.${f}` : null);
  /** A program like Proton Mail Bridge, which has a password of its own and may simply not be running. */
  const local = isLoopback(host);
  const other = server && kind !== 'sieve' ? otherWay(kind, server.tls) : null;
  const encryption = !other ? [] : [local ? t('connection.itMayExpectAnotherKindOf', { encryption: tlsNames[other.tls] }) : t('connection.manyServersUseEncryptionOnPort', { encryption: tlsNames[other.tls], port: String(other.port) })];

  // Which side it is about, the engine says in front of it. Here the place says so.
  const said = e.message.trim().replace(/^(?:Receiving mail|Sending mail|Filters): /, '');
  const message = sentence(said);
  /** Where no connection comes about, the engine names the server. Without a name, somebody has answered. */
  const named = said.includes(canonicalHost(host)) || said.includes(host);
  const problem = (at: Problem['at'], text: string, reasons: string[] = [], used = false): Problem =>
    ({ kind: e.kind, part, at, text, reasons, detail: [used ? '' : engine(said), e.detail?.trim() ?? ''].filter(Boolean).join('\n') || null });
  const withMessage = (at: Problem['at'], text: string, reasons: string[] = []) => problem(at, sentences(text, message), reasons, true);

  switch (e.kind) {
    case 'auth': {
      const notAccepted = () => ({
        password: t('connection.whoDidNotAcceptThisPassword', { who }), app_password: t('connection.whoDidNotAcceptThisApp', { who }),
        api_token: t('connection.whoDidNotAcceptThisApi', { who }), oauth: t('connection.whoDidNotAcceptThisSign', { who }),
      })[sign_in.type];
      // Often the engine knows more than that, for example that IMAP is switched off. Then nobody has to guess.
      const refusal = (at: Problem['at'], text: string, guesses: string[], known: string[] = []) =>
        (message === '' || /\bdid not accept\b/i.test(said) ? problem(at, text, guesses) : withMessage(at, text, known));
      if (sign_in.type === 'oauth') return refusal(null, t('connection.whoDidNotAcceptTheSign', { who }), [t('connection.signInAgainThePermissionMay')], [t('connection.signInAgainAndAllowWhat')]);
      if (part === 'filters') return problem(null, notAccepted(), [t('connection.youCanGoOnWithoutFilters')]);
      if (part === 'outgoing' && outgoing.protocol === 'smtp') {
        return refusal('smtp_password', separate || sign_in.type === 'password'
          ? (separate ? t('connection.whoDidNotAcceptThisPassword', { who }) : t('connection.whoDidNotAcceptYourPassword', { who }))
          : sign_in.type === 'app_password' ? t('connection.whoDidNotAcceptYourApp', { who }) : t('connection.whoDidNotAcceptYourApi', { who }),
          [separate ? t('connection.theUserNameForSendingMay') : t('connection.itMayWantOneOfIts'), t('connection.sendingFromMailProgramsMayHave')]);
      }
      if (local) return refusal('password', {
        password: t('connection.theProgramOnThisComputerDid'), app_password: t('connection.theProgramOnThisComputerDid2'), api_token: t('connection.theProgramOnThisComputerDid3'),
      }[sign_in.type], [t('connection.itHasAPasswordOfIts')]);
      return refusal('password', notAccepted(), reasonsFor(sign_in, incoming.protocol, protocol), /\bapp password\b/i.test(said) ? [t('connection.youCreateItInTheSecurity')] : []);
    }
    case 'network':
      if (local && named) return problem(field('port'), port ? t('connection.noProgramOnThisComputerAnswers', { port }) : t('connection.noProgramOnThisComputerAnswers2'), [t('connection.startTheProgramThatYourMail')]);
      // A server that is busy, or a proxy on the way. Nothing that was entered is wrong.
      if (!named) return withMessage(null, t('connection.whoCannotBeUsedRightNow', { who }), [t('connection.tryAgainInAFewMinutes')]);
      if (/\bcould not be found\b/i.test(said)) return problem(field('host'), message, [t('connection.checkTheNameForTypingErrors')], true);
      if (/\bno network connection\b/i.test(said)) return problem(null, message, [t('connection.connectThisComputerToTheInternet')], true);
      if (/\bencryption was being set up\b/i.test(said)) return problem(field('tls'), message, encryption, true);
      // There is such a computer, and nobody listens there.
      return problem(field('port'), message, encryption.length ? encryption : [t('connection.checkTheAddressForTypingErrors')], true);
    case 'timeout': return local ? problem(field('tls'), port ? t('connection.theProgramOnThisComputerDoes', { port }) : t('connection.theProgramOnThisComputerDoes2'), encryption) : problem(field('port'), port ? t('connection.whoDoesNotAnswerOnPort', { who, port }) : t('connection.whoDoesNotAnswer', { who }), encryption);
    case 'tls_required': {
      // The engine tells apart whether there is none, another kind, or one that was broken years ago.
      const text = named ? message : sentences(port ? t('connection.thereIsNoSafeConnectionTo', { who, port }) : t('connection.thereIsNoSafeConnectionTo2', { who: host }), message);
      // Only on this very computer it may have been sent without.
      const sent = server?.tls === 'none' ? null : { password: t('connection.yourPasswordWasNotSent'), app_password: t('connection.yourAppPasswordWasNotSent'), api_token: t('connection.yourApiTokenWasNotSent'), oauth: t('connection.yourSignInWasNotSent') }[sign_in.type];
      return problem(field('tls'), sentences(text, sent), [
        ...(/\boutdated\b/i.test(said) ? [] : encryption),
        t('connection.postriderSendsAPasswordOnlyWhere', { who }),
      ], true);
    }
    // Without a certificate to show there is nothing to decide.
    case 'certificate': return withMessage(field('host'), t('connection.theIdentityOfHostCannotBe', { host }), [t('connection.onlyWhoeverRunsTheServerCan')]);
    case 'protocol': return named ? problem(field('port'), message, [t('connection.thePortMayBelongToSomething')], true)
      : problem(field('port'), port ? t('connection.whoAnswersOnPortPortBut', { who, port, protocol: expected }) : t('connection.whoAnswersButNotInThe', { who, protocol: expected }), [viaUrl ? t('connection.theAddressMayBelongToSomething') : t('connection.thePortMayBelongToSomething')]);
    case 'not_found': return viaUrl ? problem('incoming.url', t('connection.thereIsNoProtocolServiceAt', { protocol })) : withMessage(field('host'), t('connection.whoWasNotFound', { who }));
    case 'rate_limited': return withMessage(null, t('connection.whoRefusesFurtherAttemptsForNow', { who }), [t('connection.waitAFewMinutesThenTry')]);
    case 'permission': return withMessage(null, t('connection.whoDoesNotLetYouIn', { who }),
      part !== 'incoming' || !('server' in incoming) ? [] : [/\bswitched off\b/i.test(said) ? t('connection.usuallyYouCanSwitchItOn') : switchedOff(protocol)]);
    case 'unsupported': {
      const chosen = server !== null && server.auth !== 'auto';
      return withMessage(viaUrl || chosen ? field('auth') : null, t('connection.whoCannotBeUsedLikeThis', { who }), chosen ? [t('connection.withAutomaticAsTheAuthentication')] : []);
    }
    default: return problem(null, message || t('connection.thatDidNotWork'), [], true);
  }
}

const switchedOff = (protocol: string) => t('connection.protocolMayBeSwitchedOffLook', { protocol });

function reasonsFor(signIn: SignIn, protocol: AccountConfig['incoming']['protocol'], name: string): string[] {
  const mail = protocol === 'imap' || protocol === 'pop3';
  if (signIn.type === 'app_password') return [t('connection.copyItOnceMoreOrCreate'), ...(mail ? [switchedOff(name)] : [])];
  if (signIn.type === 'api_token') return [t('connection.theTokenNeedsAccessToReading'), t('connection.itMayHaveExpiredOrIt')];
  if (protocol === 'ews') return [t('connection.theUserNameMayHaveTo'), t('connection.withTwoStepVerificationTheNormal')];
  return [
    t('connection.withTwoStepVerificationAndWith'),
    ...(mail ? [switchedOff(name)] : []),
    t('connection.theUserNameMayBeDifferent'),
  ];
}

/** The browser came back without a permission, or did not come back. `opened`: it got that far. */
export function explainOAuth(e: ApiError, provider: OAuthProvider, opened = true): Problem {
  const name = providerName(provider);
  const message = sentence(e.message);
  const said = (text: string, more = engine(e.message.trim())): Problem => ({ kind: e.kind, part: 'incoming', at: null, text, reasons: [], detail: [more, e.detail?.trim() ?? ''].filter(Boolean).join('\n') || null });
  // Nobody has been asked yet. The engine objects to something in the settings, and says to what.
  if (!opened && e.kind !== 'network') {
    // Who signs in at one company, and has the mail at another, would hand the one's key to the other.
    const reasons = e.kind === 'permission' ? [t('connection.checkTheNamesOfTheServers')] : [];
    return { ...said(message || t('connection.theSignInCouldNotBe'), ''), reasons };
  }
  switch (e.kind) {
    case 'cancelled': return said(t('connection.theSignInInTheBrowser'));
    case 'timeout': return said(t('connection.noAnswerCameFromTheBrowser'));
    case 'auth': case 'permission': return said(t('connection.nameDidNotGivePostriderAccess', { name }));
    // The engine names a service that somebody entered by its host alone.
    case 'network': return said(e.message.includes((provider.type === 'custom' && hostOf(provider.issuer)) || name) ? message : sentences(t('connection.cannotReachName', { name }), message), '');
    default: return said(message || t('connection.thatDidNotWork'), '');
  }
}
/** The provider lets only programs in that are registered there. The contract has no kind of its own for this. */
export const wantsClient = (e: ApiError): boolean => (e.kind === 'invalid' || e.kind === 'unsupported') && /\bclient ID\b/i.test(e.message);
