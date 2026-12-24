// A door with a lock of its own in front of a server. Everybody in the testbed has the same password, and
// nobody can change theirs; here somebody can. It takes no encryption, which a program on this computer need not.
import { connect, createServer, type AddressInfo, type Server, type Socket } from 'node:net';
import { host, password } from './servers';

export class Gate {
  readonly #server: Server;
  readonly #open = new Set<Socket>();
  /** `password`: the one that opens it now. */
  private constructor(target: number, public password: string) {
    this.#server = createServer((near) => {
      const far = connect(target, host);
      for (const [from, to] of [[near, far], [far, near]] as const) {
        this.#open.add(from);
        from.on('error', () => {}).on('close', () => { this.#open.delete(from); to.destroy(); });
      }
      far.pipe(near);
      let rest = '';
      near.on('data', (d) => {
        rest += d.toString('latin1');
        const end = rest.lastIndexOf('\n') + 1;
        far.write(rest.slice(0, end).replace(/^((?:.*\bPLAIN )?)([\w+/]{8,}={0,2})\r$/gm, (line, before: string, said: string) => this.#translate(line, before, said)), 'latin1');
        rest = rest.slice(end);
      });
    });
  }
  static async to(target: number, password: string): Promise<Gate> {
    const gate = new Gate(target, password);
    await new Promise<void>((ready) => gate.#server.listen(0, host, ready));
    return gate;
  }
  get port(): number {
    return (this.#server.address() as AddressInfo).port;
  }
  /** Anything else stays as it is. */
  #translate(line: string, before: string, said: string): string {
    const parts = Buffer.from(said, 'base64').toString().split('\0');
    if (parts.length !== 3 || !parts[1]!.endsWith('.test')) return line;
    return `${before}${Buffer.from([parts[0], parts[1], parts[2] === this.password ? password : 'something else'].join('\0')).toString('base64')}\r`;
  }
  /** What providers do when the password changes: nobody stays signed in. */
  change(to: string): void {
    this.password = to;
    for (const s of this.#open) s.destroy();
  }
  close(): void {
    this.#server.close();
    for (const s of this.#open) s.destroy();
  }
}
