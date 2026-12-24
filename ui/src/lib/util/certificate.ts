// What to say about a certificate that proves nothing, and what has to happen before anybody accepts it.
// Everything in one is the word of whoever has answered, who may be hostile: it is only ever shown as text,
// and not enough of it to push what matters off the screen.
import type { CertificateProblem } from '$lib/ipc/client';
import { fmt } from './format';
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
      title: 'The program on this computer has another certificate', compare: false, accept: null,
      lead: `This computer trusted the one it had before, and does not trust this one. Your ${secret} has not been sent there.`,
      advice: 'There is no exception in this case. If you have installed Proton Mail Bridge again or reset it, open its settings and install the Bridge certificate once more. If you have not, look at which program is running.',
    };
  }
  if (!c.can_trust) {
    return {
      title: `${c.host} cannot prove its identity`, lead: between(secret), compare: false, accept: null,
      advice: `${clock(c)}There is no exception for this server. Either it had a valid certificate before, or it belongs to a provider whose certificates are always valid, so something is wrong on the way there. Hotels and some companies put themselves in between: try another network, and otherwise ask your provider.`,
    };
  }
  if (known) {
    const [before, now] = known.host === c.host ? [`port ${known.port}`, `port ${c.port}`] : [known.host, c.host];
    return { title: `${c.host} uses the same certificate again`, lead: `It is the one you have accepted for ${before}, so there is nothing new to compare. It has to be accepted for ${now} as well.`, advice: '', compare: false, accept: 'Accept it here as well' };
  }
  // A program on this computer. Nobody is in between, and what it shows can hardly be compared with anything.
  if (isLoopback(c.host) && before) {
    const proton = /\bProton\b/.test(before.subject);
    const program = proton ? 'Proton Mail Bridge' : 'the program on this computer';
    return {
      title: `${proton ? 'Proton Mail Bridge' : 'The program on this computer'} has a new certificate`, compare: false, accept: 'Accept the new certificate',
      lead: `It is not the one that you accepted before, so Postrider does not know whether this is still ${program}. Your ${secret} has not been sent there.`,
      advice: `This is normal after you have installed ${program} again or reset it. If you have done neither, go back and look at which program is running: whatever answers here would get your password.`,
    };
  }
  if (isLoopback(c.host)) {
    return {
      title: 'Do you know this program?', compare: false, accept: 'Accept its certificate',
      lead: `A program on this computer answers at port ${c.port}. ${c.issuer === c.subject ? 'It has made its certificate itself, as Proton Mail Bridge and similar programs do, so nobody else can confirm what it is.'
        : `Its certificate ${hasExpired(c) ? 'has expired' : isForAnother(c) ? 'was issued for another name' : 'cannot be verified'}, so it does not prove what it is.`}`,
      advice: 'If you have installed such a program and it is running, this is it. If not, go back: whatever answers here would get your password.',
    };
  }
  return {
    title: `${c.host} cannot prove its identity`, lead: between(secret), compare: true, accept: 'Always accept this certificate',
    advice: hasExpired(c) ? `${clock(c)}Usually somebody forgot to renew it, and it is put right within a day. Try again later, or tell whoever runs the server.`
      // Common with small providers, whose customers enter a name of their own. Whoever is in between could show one, too.
      : isForAnother(c) ? 'The certificate itself is in order, but it was issued for another name than the one you entered. If your provider lists its server under that name, go back and enter it that way. If you have never seen the name, do not use it.'
      // Somebody else has signed it, whom this computer does not know.
      : c.issuer !== c.subject ? 'Companies and schools often have an authority of their own. Their IT department can install it on this computer, which is the better way, or tell you the fingerprint to compare. With any other provider, ask there, or try again in another network.'
      : `${clock(c)}If you run this server yourself, compare the fingerprint with the one shown on the server. In every other case, ask your provider, or try again in another network.`,
  };
}
const between = (secret: string) => `Somebody between you and the server may be pretending to be it, to get at your mail and your password. Your ${secret} has not been sent there.`;

export const hasExpired = (c: CertificateProblem): boolean => c.not_after * 1000 < Date.now();
/**
 * Every certificate is only good for some time. A computer whose battery was empty can believe that it is 2001, and
 * then none is, whatever the server does.
 */
function clock(c: CertificateProblem): string {
  if (!/(^|; )(expired on|not valid before) /i.test(c.reason)) return '';
  return `On this computer it is ${fmt({ dateStyle: 'long' }).format(Date.now())}. If that is wrong, set its clock, for with a wrong date no server can prove anything. `;
}
/** Nothing else is wrong with it. The engine puts several reasons next to each other, with semicolons between them. */
const isForAnother = (c: CertificateProblem): boolean => /^issued for [^;]+$/i.test(c.reason);

/** `CN=mail.example.com` alone is just a name. */
export function nameIn(certificateName: string): string {
  const all = visible(certificateName).trim();
  const text = /^CN=([^,=]+)$/i.exec(all)?.[1] ?? all;
  return text.length > 120 ? `${text.slice(0, 120)}…` : text || 'Not stated';
}
export const issuerOf = (c: CertificateProblem): string => (c.issuer === c.subject ? `${nameIn(c.issuer)} (itself)` : nameIn(c.issuer));

/** A damaged certificate can claim a date that no calendar has. */
export function lastDay(c: CertificateProblem): string {
  try { return fmt({ dateStyle: 'long' }).format(c.not_after * 1000); } catch { return 'Not readable'; }
}
/** In pairs with colons, as every other tool prints it, and in lines that can be compared one by one. */
export const fingerprintLines = (sha256: string): string[] => (sha256.toUpperCase().match(/../g) ?? []).join(':').match(/(?:..:?){1,8}/g) ?? [];
