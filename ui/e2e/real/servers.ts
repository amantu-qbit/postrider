// The mail servers of the testbed as these tests need them: new users, mail that arrives, another device,
// and a look at what a server really has. `testbed/README.md` describes the servers.
import { randomBytes } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { get as plain, type IncomingMessage } from 'node:http';
import { get as encrypted } from 'node:https';
import { connect, type Socket } from 'node:net';
import { fileURLToPath } from 'node:url';
import type { AccountConfig, ServerConfig, TlsMode } from '../../src/lib/ipc/api.gen';
import type { Wire } from './wire';

const folder = process.env.POSTRIDER_TESTBED_RUN ?? fileURLToPath(new URL('../../../testbed/run', import.meta.url));
const settings = new Map<string, string>();
try {
  for (const line of readFileSync(`${folder}/env`, 'utf8').split('\n')) {
    const found = /^POSTRIDER_TESTBED_(\w+)=(.*)$/.exec(line);
    if (found) settings.set(found[1]!, found[2]!);
  }
} catch {
  throw new Error(`There are no mail servers in ${folder}. Start them with "sudo testbed/up", or name their folder in POSTRIDER_TESTBED_RUN.`);
}
function setting(name: string): string {
  const value = settings.get(name);
  if (value === undefined) throw new Error(`${folder}/env does not say POSTRIDER_TESTBED_${name}`);
  return value;
}
export const port = (name: string): number => Number(setting(name));
export const host = setting('HOST');
/** What makes their certificates valid. */
export const ca = setting('CA');
/** Of everybody. */
export const password = setting('PASSWORD');

/** The service where people sign in with the browser. What it gives out is good for the first server and for sending. */
export const signInService = `localhost:${setting('OAUTH_HTTPS')}`;
/** What the browser does with the page that was opened in it. The service asks nobody, and sends it back at once. */
export async function goThrough(page: string): Promise<string> {
  const to = (url: string) => new Promise<IncomingMessage>((resolve, reject) => {
    (url.startsWith('https:') ? encrypted(url, { ca: readFileSync(ca) }, resolve) : plain(url, resolve)).once('error', reject);
  });
  const answer = await to(page);
  answer.resume();
  const back = answer.headers.location;
  if (!back) throw new Error(`The sign-in service answers with ${answer.statusCode} and does not send the browser back`);
  return Buffer.concat(await (await to(back)).toArray() as Buffer[]).toString();
}

/** Dovecot with everything, Dovecot with next to nothing, and Stalwart, which speaks JMAP. */
export type Kind = 'full' | 'minimal' | 'stalwart';

export interface Mail {
  from?: string;
  /** Whom it is addressed to, if not the user it arrives for. */
  to?: string;
  subject: string;
  text?: string;
  html?: string;
  /** Complete lines of the header. */
  headers?: string[];
  files?: { name: string; type: string; content: string }[];
}

export class User {
  readonly name: string;
  readonly password = password;
  /** Lines through which the program reaches the servers, for tests in which they fail. Set them before the account is added. */
  wires: { incoming?: Wire; outgoing?: Wire } = {};
  /** Every name is a user, and the mailbox is there when it is first used. */
  constructor(readonly kind: Kind = 'full', tag = 'ui') {
    this.name = `${tag}-${randomBytes(5).toString('hex')}@${kind}.test`;
  }

  /** Whoever sends mail through Postfix. It knows the users of the first server only. */
  get sender(): string {
    return this.name.replace('@minimal.test', '@full.test');
  }
  get config(): AccountConfig {
    const { incoming, outgoing: out } = this.wires;
    const server = (name: string, tls: TlsMode = 'implicit', wire?: Wire): ServerConfig => ({ host, port: wire?.port ?? port(name), tls, username: this.name, auth: 'auto' });
    const sign_in = { type: 'password' } as const;
    if (this.kind === 'stalwart') {
      const session_url = incoming ? `https://localhost:${incoming.port}/jmap/session` : setting('STALWART_JMAP');
      // With the usual port the program finds the server for filters by itself.
      return { incoming: { protocol: 'jmap', session_url, username: this.name }, outgoing: { protocol: 'same_as_incoming' }, sieve: server('STALWART_SIEVE', 'start_tls'), sign_in };
    }
    const outgoing = { protocol: 'smtp', server: { ...server('SUBMISSIONS', 'implicit', out), username: this.sender } } as const;
    if (this.kind === 'minimal') return { incoming: { protocol: 'imap', server: server('MINIMAL_IMAPS', 'implicit', incoming) }, outgoing, sieve: null, sign_in };
    return { incoming: { protocol: 'imap', server: server('FULL_IMAPS', 'implicit', incoming) }, outgoing, sieve: server('FULL_SIEVE', 'start_tls'), sign_in };
  }
  /** The port behind which this user's mail is, for a line of one's own to it. */
  get incomingPort(): number {
    // Behind the other port, Stalwart names addresses that lead past the line.
    return port({ full: 'FULL_IMAPS', minimal: 'MINIMAL_IMAPS', stalwart: 'STALWART_HTTPS_ANY_PORT' }[this.kind]);
  }

  /** A message arrives for this user, written by somebody else. `sender`: who hears about it if something is to be answered. */
  async deliver(mail: Mail | string, sender = 'sender@example.org'): Promise<void> {
    const line = await Line.to(port(`${this.kind.toUpperCase()}_LMTP`));
    await line.answer(/^220 /);
    await line.ask('LHLO localhost', /^250 /);
    await line.ask(`MAIL FROM:<${sender}>`, /^250 /);
    await line.ask(`RCPT TO:<${this.name}>`, /^250 /);
    await line.ask('DATA', /^354/);
    const raw = typeof mail === 'string' ? mail : written(mail, this.name);
    await line.ask(`${raw.replace(/\r?\n/g, '\r\n').replace(/^\./gm, '..')}\r\n.`, /^250 /);
    line.close();
  }

  /** The same mailbox on another device. */
  async elsewhere<T>(act: (device: Device) => Promise<T>): Promise<T> {
    const line = await Line.to(port(`${this.kind.toUpperCase()}_IMAP_PLAIN`));
    await line.answer(/^\* OK/);
    const device = new Device(line);
    await device.do(`LOGIN ${this.name} ${this.password}`);
    try {
      return await act(device);
    } finally {
      line.close();
    }
  }
  /** What the server has in a folder. */
  async messages(name = 'INBOX'): Promise<Stored[]> {
    return this.elsewhere((d) => d.messages(name));
  }
}

function written(mail: Mail, to: string, at = new Date()): string {
  const id = randomBytes(8).toString('hex');
  const part = (type: string, body: string, more = '') =>
    `Content-Type: ${type}; charset=utf-8\n${more}Content-Transfer-Encoding: base64\n\n${Buffer.from(body).toString('base64').replace(/.{76}/g, '$&\n')}\n`;
  const several = (kind: string, edge: string, parts: string[]) => `Content-Type: multipart/${kind}; boundary="${edge}"\n\n${parts.map((p) => `--${edge}\n${p}`).join('')}--${edge}--\n`;
  const text = part('text/plain', mail.text ?? '');
  const body = mail.html === undefined ? text : several('alternative', `b${id}`, [text, part('text/html', mail.html)]);
  const content = mail.files === undefined ? body
    : several('mixed', `m${id}`, [body, ...mail.files.map((f) => part(f.type, f.content, `Content-Disposition: attachment; filename="${f.name}"\n`))]);
  return [
    `From: ${mail.from ?? 'Ines Carvalho <ines@example.org>'}`, `To: ${mail.to ?? `<${to}>`}`, `Subject: =?utf-8?B?${Buffer.from(mail.subject).toString('base64')}?=`,
    `Date: ${at.toUTCString().replace('GMT', '+0000')}`, `Message-ID: <${id}@example.org>`, 'MIME-Version: 1.0', ...(mail.headers ?? []), content,
  ].join('\n');
}

export interface Stored { uid: number; flags: string[]; raw: string; subject: string }

/** Just enough IMAP to be another program with the same mailbox. */
export class Device {
  #line: Line;
  #n = 0;
  constructor(line: Line) {
    this.#line = line;
  }
  /** One command. Returns what came before the answer to it. */
  async do(command: string): Promise<string> {
    const tag = `x${++this.#n}`;
    const said = await this.#line.ask(`${tag} ${command}`, new RegExp(`^${tag} `, 'm'));
    const at = said.lastIndexOf(`${tag} `);
    if (!said.startsWith(`${tag} OK`, at)) throw new Error(`${command.replace(/^LOGIN .*/, 'LOGIN')}: ${said.slice(at)}`);
    return said.slice(0, at);
  }
  /** Puts a message into a folder, as if it had arrived at that time. `flags`: like `\\Seen \\Flagged`. */
  async put(name: string, mail: Mail | string, at: Date, flags = ''): Promise<void> {
    const raw = (typeof mail === 'string' ? mail : written(mail, 'me@example.org', at)).replace(/\r?\n/g, '\r\n');
    const [, day, month, year, time] = /^\w+, (\d+) (\w+) (\d+) ([\d:]+)/.exec(at.toUTCString())!;
    await this.do(`APPEND "${name}" (${flags}) "${day}-${month}-${year} ${time} +0000" {${Buffer.byteLength(raw)}+}\r\n${raw}`);
  }
  /** Makes a folder as mail programs do, which want to see it again. */
  async create(name: string): Promise<void> {
    await this.do(`CREATE "${name}"`);
    await this.do(`SUBSCRIBE "${name}"`);
  }
  /** A message as it is, with the day the server got it, like `02-Mar-2020 10:00:00 +0000`. */
  async append(name: string, raw: string, date: string): Promise<void> {
    const tag = `x${++this.#n}`;
    await this.#line.ask(`${tag} APPEND "${name}" "${date}" {${raw.length}}`, /^\+ /);
    await this.#line.ask(raw, new RegExp(`^${tag} OK`, 'm'));
  }
  async folders(): Promise<string[]> {
    return [...(await this.do('LIST "" "*"')).matchAll(/^\* LIST \([^)]*\) (?:"[^"]*"|NIL) (.*?)\r?$/gm)].map((m) => m[1]!.replace(/^"|"$/g, ''));
  }
  /** Stores many letters at once, the first one first, as if they had arrived when they were written. They are ASCII, with lines that end in CRLF. */
  async store(name: string, letters: readonly string[]): Promise<void> {
    const received = (letter: string) => /^Date: \w+, (\d+) (\w+) (\d+) ([\d:]+ [+-]\d+)/m.exec(letter)?.slice(1) ?? [];
    await this.do(`APPEND "${name}"${letters.map((l) => {
      const [day, month, year, time] = received(l);
      return ` "${day!.padStart(2)}-${month}-${year} ${time}" {${l.length}+}\r\n${l}`;
    }).join('')}`);
  }
  async messages(name: string): Promise<Stored[]> {
    const selected = await this.do(`EXAMINE "${name}"`);
    if (/^\* 0 EXISTS/m.test(selected)) return [];
    let rest = await this.do('FETCH 1:* (UID FLAGS BODY.PEEK[])');
    const all: Stored[] = [];
    for (;;) {
      const literal = /\{(\d+)\}\r\n/.exec(rest);
      if (!literal) return all;
      const from = literal.index + literal[0].length, to = from + Number(literal[1]);
      const raw = rest.slice(from, to);
      const next = rest.indexOf('\r\n* ', to);
      const about = rest.slice(0, literal.index) + (next < 0 ? rest.slice(to) : rest.slice(to, next));
      const subject = Buffer.from(/^Subject: (.*(?:\r\n[ \t].*)*)/im.exec(raw)?.[1] ?? '', 'latin1').toString();
      all.push({
        uid: Number(/UID (\d+)/.exec(about)?.[1]), flags: /FLAGS \(([^)]*)\)/.exec(about)?.[1]?.split(' ').filter(Boolean) ?? [], raw,
        subject: subject.replace(/\r\n(?=[ \t])/g, '').replace(/=\?utf-8\?B\?([^?]*)\?=/gi, (_, b: string) => Buffer.from(b, 'base64').toString())
          .replace(/=\?utf-8\?Q\?([^?]*)\?=/gi, (_, q: string) => decodeURIComponent(q.replace(/_/g, ' ').replace(/=([0-9A-F]{2})/gi, '%$1'))),
      });
      rest = next < 0 ? '' : rest.slice(next);
    }
  }
}

/** A connection on which one speaks after the other. Bytes are kept as Latin-1. */
class Line {
  #socket: Socket;
  #said = '';
  #over = false;
  #heard: () => void = () => {};

  static to(port: number): Promise<Line> {
    return new Promise((resolve, reject) => {
      const socket = connect(port, host);
      socket.once('error', reject);
      socket.once('connect', () => resolve(new Line(socket)));
    });
  }
  private constructor(socket: Socket) {
    this.#socket = socket;
    socket.setTimeout(20_000, () => socket.destroy(new Error('The test server does not answer')));
    socket.on('data', (d) => { this.#said += d.toString('latin1'); this.#heard(); });
    socket.on('close', () => { this.#over = true; this.#heard(); });
    socket.on('error', () => {});
  }
  ask(text: string, answer: RegExp): Promise<string> {
    this.#socket.write(`${text}\r\n`);
    return this.answer(answer);
  }
  /** Everything up to the line that matches. */
  async answer(last: RegExp): Promise<string> {
    const line = new RegExp(last.source, 'm');
    for (;;) {
      const found = line.exec(this.#said);
      const end = found ? this.#said.indexOf('\r\n', found.index) : -1;
      if (end >= 0) {
        const said = this.#said.slice(0, end + 2);
        this.#said = this.#said.slice(end + 2);
        return said;
      }
      if (this.#over) throw new Error(`The test server said ${JSON.stringify(this.#said.slice(-300))} and hung up`);
      if (/^[45]\d\d /m.test(this.#said)) throw new Error(`The test server refused: ${this.#said}`);
      await new Promise<void>((heard) => (this.#heard = heard));
    }
  }
  close(): void {
    this.#socket.destroy();
  }
}
