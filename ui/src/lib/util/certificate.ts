// What to say about a certificate that proves nothing, and what has to happen before anybody accepts it.
// Everything in one is the word of whoever has answered, who may be hostile: it is only ever shown as text,
// and not enough of it to push what matters off the screen.
import { engine } from '$lib/i18n/engine';
import { t } from '$lib/i18n/i18n.svelte';
import type { CertificateProblem } from '$lib/ipc/client';
import { fmt, sentences } from './format';
import { isLoopback } from './servers';
import { visible } from './visible';

export interface Judgement {
  title: string;
  /** What it may mean. */
  lead: string;
  /** What one can do about it. */
  advice: string;
  /** Only the user can tell whether it is the right one, by comparing the fingerprint. */
  compare: boolean;
  /** What the button says that accepts it, or `null` where nothing can be accepted. */
  accept: string | null;
}

/**
 * `known`: the same certificate, accepted before for another server or port. `secret`: what has not been sent yet.
 * `before`: another one that was accepted for the same program on this computer (`replaced`).
 */
export function judge(c: CertificateProblem, known: CertificateProblem | null, secret: string, before: CertificateProblem | null = null): Judgement {
  // The engine has seen a proper one there. Bridge can put its own among those that the computer trusts.
  if (!c.can_trust && isLoopback(c.host)) {
    return {
      title: t('connection.theProgramHasAnotherCertificate'), compare: false, accept: null,
      lead: t('connection.thisComputerTrustedTheOneBefore', { secret }),
      advice: t('connection.thereIsNoExceptionInThis'),
    };
  }
  if (!c.can_trust) {
    return {
      title: t('connection.hostCannotProveItsIdentity', { host: c.host }), lead: between(secret), compare: false, accept: null,
      advice: clock(c, t('connection.thereIsNoExceptionForThis')),
    };
  }
  if (known) {
    const lead = known.host === c.host
      ? t('connection.itIsTheOneYouHave', { before: String(known.port), now: String(c.port) })
      : t('connection.itIsTheOneYouHave2', { before: known.host, now: c.host });
    return { title: t('connection.hostUsesTheSameCertificateAgain', { host: c.host }), lead, advice: '', compare: false, accept: t('connection.acceptItHereAsWell') };
  }
  // A program on this computer. Nobody is in between, and what it shows can hardly be compared with anything.
  if (isLoopback(c.host) && before) {
    const proton = /\bProton\b/.test(before.subject);
    return {
      title: proton ? t('connection.protonMailBridgeHasANew') : t('connection.theProgramHasANewCertificate'), compare: false, accept: t('connection.acceptTheNewCertificate'),
      lead: proton ? t('connection.itIsNotTheOneProton', { secret })
        : t('connection.itIsNotTheOneProgram', { secret }),
      advice: proton ? t('connection.thisIsNormalAfterProton')
        : t('connection.thisIsNormalAfterProgram'),
    };
  }
  if (isLoopback(c.host)) {
    return {
      title: t('connection.doYouKnowThisProgram'), compare: false, accept: t('connection.acceptItsCertificate'),
      lead: sentences(t('connection.aProgramOnThisComputerAnswers', { port: String(c.port) }),
        c.issuer === c.subject ? t('connection.itHasMadeItsCertificateItself')
        : hasExpired(c) ? t('connection.itsCertificateHasExpiredSoIt')
        : isForAnother(c) ? t('connection.itsCertificateWasIssuedForAnother') : t('connection.itsCertificateCannotBeVerifiedSo')),
      advice: t('connection.ifYouHaveInstalledSuchA'),
    };
  }
  return {
    title: t('connection.hostCannotProveItsIdentity', { host: c.host }), lead: between(secret), compare: true, accept: t('connection.alwaysAcceptThisCertificate'),
    advice: hasExpired(c) ? clock(c, t('connection.usuallySomebodyForgotToRenewIt'))
      // Common with small providers, whose customers enter a name of their own. Whoever is in between could show one, too.
      : isForAnother(c) ? t('connection.theCertificateItselfIsInOrder')
      // Somebody else has signed it, whom this computer does not know.
      : c.issuer !== c.subject ? t('connection.companiesAndSchoolsOftenHaveAn')
      : clock(c, t('connection.ifYouRunThisServerYourself')),
  };
}
const between = (secret: string): string => t('connection.somebodyBetweenYouAndTheServer', { secret });

export const hasExpired = (c: CertificateProblem): boolean => c.not_after * 1000 < Date.now();
/**
 * Every certificate is only good for some time. A computer whose battery was empty can believe that it is 2001, and
 * then none is, whatever the server does.
 */
function clock(c: CertificateProblem, rest: string): string {
  if (!/(^|; )(expired on|not valid before) /i.test(c.reason)) return rest;
  return sentences(t('connection.onThisComputerItIsDate', { date: fmt({ dateStyle: 'long' }).format(Date.now()) }), rest);
}
/** What is wrong with it, in the language of the user. */
export const reasonOf = (c: CertificateProblem): string => c.reason.split('; ').map(engine).join('; ');
/** Nothing else is wrong with it. The engine puts several reasons next to each other, with semicolons between them. */
const isForAnother = (c: CertificateProblem): boolean => /^issued for [^;]+$/i.test(c.reason);

/** `CN=mail.example.com` alone is just a name. */
export function nameIn(certificateName: string): string {
  const all = visible(certificateName).trim();
  const text = /^CN=([^,=]+)$/i.exec(all)?.[1] ?? all;
  return text.length > 120 ? `${text.slice(0, 120)}…` : text || t('connection.notStated');
}
export const issuerOf = (c: CertificateProblem): string => (c.issuer === c.subject ? t('connection.nameItself', { name: nameIn(c.issuer) }) : nameIn(c.issuer));

/** A damaged certificate can claim a date that no calendar has. */
export function lastDay(c: CertificateProblem): string {
  try { return fmt({ dateStyle: 'long' }).format(c.not_after * 1000); } catch { return t('connection.notReadable'); }
}
/** In pairs with colons, as every other tool prints it, and in lines that can be compared one by one. */
export const fingerprintLines = (sha256: string): string[] => (sha256.toUpperCase().match(/../g) ?? []).join(':').match(/(?:..:?){1,8}/g) ?? [];
