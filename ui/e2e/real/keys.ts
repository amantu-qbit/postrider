// Somebody who signs and encrypts with other programs than ours: GnuPG, and OpenSSL for S/MIME.
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

function run(program: string, args: string[], input = ''): string {
  const done = spawnSync(program, args, { input: Buffer.from(input, 'latin1'), maxBuffer: 1 << 26 });
  if (done.status !== 0) throw new Error(`${program} ${args.join(' ')}: ${done.error?.message ?? done.stderr.toString()}`);
  return done.stdout.toString('latin1');
}
const lines = (text: string): string => text.replace(/\r?\n/g, '\r\n');
/** One part of a letter, as text. What is signed must not change on the way, so it is ASCII. */
export const textPart = (text: string, headers: string[] = []): string => lines([
  'Content-Type: text/plain; charset=utf-8', 'Content-Transfer-Encoding: base64', ...headers, '', Buffer.from(text).toString('base64').replace(/.{76}/g, '$&\n'), ''].join('\n'));

const VALID = /\[GNUPG:\] VALIDSIG (\w+)/;
/** The parts of a letter, byte by byte. */
function pieces(letter: string): string[] {
  const start = letter.indexOf('\r\n\r\n');
  const boundary = /boundary="?([^";\r\n]+)/i.exec(letter.slice(0, start))![1]!;
  return letter.slice(start + 2).split(`\r\n--${boundary}`).slice(1, -1).map((p) => p.slice(2));
}

/** A home folder of GnuPG with keys in it. */
export class GnuPG {
  readonly #home = mkdtempSync(join(tmpdir(), 'gpg-'));
  /** `passphrase`: what protects the private keys in it. */
  constructor(private readonly passphrase = '') {}
  #gpg(args: string[], input?: string): string {
    return run('gpg', ['--homedir', this.#home, '--batch', '--quiet', '--yes', '--trust-model', 'always', '--pinentry-mode', 'loopback', '--passphrase', this.passphrase, ...args], input);
  }
  /** `Name <address>`, able to sign and to encrypt. Returns the fingerprint. */
  key(who: string): string {
    this.#gpg(['--quick-gen-key', who, 'ed25519', 'cert,sign', 'never']);
    const fingerprint = /^fpr:+([0-9A-F]+):/m.exec(this.#gpg(['--with-colons', '--list-keys', who.replace(/.*<|>.*/g, '')]))![1]!;
    this.#gpg(['--quick-add-key', fingerprint, 'cv25519', 'encr', 'never']);
    return fingerprint;
  }
  public(who: string): string {
    return this.#gpg(['--armor', '--export', who]);
  }
  /** The same without letters around it, as providers publish it. */
  binary(who: string): string {
    return this.#gpg(['--export', who]);
  }
  /** Where the provider of this address publishes the key (Web Key Directory). */
  published(address: string): string {
    const hash = new RegExp(`(\\w+)@${address.split('@')[1]!.replace('.', '\\.')}$`, 'm').exec(this.#gpg(['--with-wkd-hash', '--list-keys', address]))![1];
    const [local, domain] = address.split('@');
    return `https://openpgpkey.${domain}/.well-known/openpgpkey/${domain}/hu/${hash}?l=${local}`;
  }
  /** Not protected, as only tests should have it. */
  secret(who: string): string {
    return this.#gpg(['--armor', '--export-secret-keys', who]);
  }
  import(key: string): void {
    this.#gpg(['--import'], key);
  }
  /** The body of a signed letter (RFC 3156), beginning with its `Content-Type`. */
  signed(part: string, by: string): string {
    const signature = this.#gpg(['--armor', '--digest-algo', 'SHA512', '--local-user', by, '--detach-sign'], part.replace(/\r\n$/, ''));
    return lines(`Content-Type: multipart/signed; boundary="signed"; micalg=pgp-sha512; protocol="application/pgp-signature"\n\n--signed\n${part.replace(/\r\n$/, '')}\n--signed\nContent-Type: application/pgp-signature; name="signature.asc"\n\n${signature}\n--signed--\n`);
  }
  /** The body of an encrypted letter. `by`: also signed. */
  encrypted(part: string, to: string[], by?: string): string {
    const text = this.#gpg(['--armor', ...to.flatMap((t) => ['--recipient', t]), ...(by ? ['--local-user', by, '--sign'] : []), '--encrypt'], part);
    return lines(`Content-Type: multipart/encrypted; boundary="sealed"; protocol="application/pgp-encrypted"\n\n--sealed\nContent-Type: application/pgp-encrypted\n\nVersion: 1\n\n--sealed\nContent-Type: application/octet-stream; name="encrypted.asc"\n\n${text}\n--sealed--\n`);
  }
  /** Opens an encrypted letter. `signer`: whose good signature is in it. `readers`: how many keys can open it. */
  open(letter: string): { part: string; signer: string | null; readers: number } {
    const sealed = /-----BEGIN PGP MESSAGE-----[^]*-----END PGP MESSAGE-----/.exec(letter)?.[0];
    if (!sealed) throw new Error('This letter is not encrypted');
    const { said, text } = this.#asked(['--decrypt'], sealed);
    return { part: text, signer: VALID.exec(said)?.[1] ?? null, readers: said.match(/ENC_TO /g)?.length ?? 0 };
  }
  /** Checks the signature beside a text. */
  check(letter: string): { part: string; signer: string | null } {
    const [part, signature] = pieces(letter);
    const [text, proof] = [join(this.#home, 'text'), join(this.#home, 'proof')];
    writeFileSync(text, part!, 'latin1');
    writeFileSync(proof, signature!.slice(signature!.indexOf('-----BEGIN')), 'latin1');
    return { part: part!, signer: VALID.exec(this.#asked(['--verify', proof, text]).said)?.[1] ?? null };
  }
  #asked(args: string[], input = ''): { said: string; text: string } {
    const done = spawnSync('gpg', ['--homedir', this.#home, '--batch', '--trust-model', 'always', '--pinentry-mode', 'loopback', '--passphrase', this.passphrase, '--status-fd', '2', ...args], { input: Buffer.from(input, 'latin1'), maxBuffer: 1 << 26 });
    // It is an error as well if only the key of the signer is missing.
    if (done.status !== 0 && !done.stderr.includes('DECRYPTION_OKAY')) throw new Error(`gpg ${args.join(' ')}: ${done.stderr.toString()}`);
    return { said: done.stderr.toString(), text: done.stdout.toString('latin1') };
  }
  close(): void {
    spawnSync('gpgconf', ['--homedir', this.#home, '--kill', 'gpg-agent']);
    rmSync(this.#home, { recursive: true, force: true });
  }
}

/** Somebody with a certificate from an authority of their own. */
export class Certified {
  readonly #folder = mkdtempSync(join(tmpdir(), 'smime-'));
  constructor(readonly name: string, readonly address: string) {
    const openssl = (...args: string[]) => run('openssl', args);
    openssl('req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '30', '-subj', '/CN=Harbour CA', '-keyout', this.#at('ca.key'), '-out', this.authority,
      '-addext', 'basicConstraints=critical,CA:TRUE', '-addext', 'keyUsage=critical,keyCertSign,cRLSign');
    openssl('req', '-newkey', 'rsa:2048', '-nodes', '-subj', `/CN=${name}/emailAddress=${address}`, '-keyout', this.#at('key'), '-out', this.#at('request'));
    writeFileSync(this.#at('extensions'), `subjectAltName=email:${address}\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=emailProtection\nbasicConstraints=critical,CA:FALSE\n`);
    openssl('x509', '-req', '-in', this.#at('request'), '-CA', this.authority, '-CAkey', this.#at('ca.key'), '-CAcreateserial', '-days', '20', '-extfile', this.#at('extensions'), '-out', this.certificate);
  }
  #at(name: string): string {
    return join(this.#folder, name);
  }
  get authority(): string {
    return this.#at('ca.pem');
  }
  get certificate(): string {
    return this.#at('certificate.pem');
  }
  /** Certificate and key in one file, as browsers and authorities hand them out. */
  p12(password: string): string {
    run('openssl', ['pkcs12', '-export', '-in', this.certificate, '-inkey', this.#at('key'), '-certfile', this.authority, '-passout', `pass:${password}`, '-out', this.#at('me.p12')]);
    return this.#at('me.p12');
  }
  signed(part: string): string {
    return this.#cms(['-sign', '-signer', this.certificate, '-inkey', this.#at('key'), '-certfile', this.authority, '-md', 'sha256'], part);
  }
  /** For somebody who has a certificate as well. */
  static encrypted(part: string, to: Certified): string {
    return to.#cms(['-encrypt', '-aes-256-cbc'], part, [to.certificate]);
  }
  /** Opens a letter that is encrypted for this certificate. */
  open(letter: string): string {
    writeFileSync(this.#at('got'), letter, 'latin1');
    return run('openssl', ['cms', '-decrypt', '-in', this.#at('got'), '-inkey', this.#at('key'), '-recip', this.certificate]);
  }
  /** What is signed in this, with a certificate from the authority of somebody. Anything wrong with it is an error. */
  check(signed: string, by: Certified): string {
    writeFileSync(this.#at('got'), signed, 'latin1');
    return run('openssl', ['cms', '-verify', '-in', this.#at('got'), '-CAfile', by.authority]);
  }
  #cms(how: string[], part: string, last: string[] = []): string {
    writeFileSync(this.#at('part'), part, 'latin1');
    run('openssl', ['cms', ...how, '-in', this.#at('part'), '-outform', 'SMIME', '-out', this.#at('out'), ...last]);
    return lines(readFileSync(this.#at('out'), 'latin1').replace(/^MIME-Version: .*\r?\n/m, ''));
  }
  close(): void {
    rmSync(this.#folder, { recursive: true, force: true });
  }
}
