// The line between the program and a server, which can be slow, break, or fall silent. The servers belong to
// all tests and stay as they are.
import { connect, createServer, type AddressInfo, type Server, type Socket } from 'node:net';
import { host } from './servers';

const all = new Set<Wire>();

export class Wire {
  readonly #server: Server;
  readonly #target: number;
  readonly #sockets = new Set<Socket>();
  #port = 0;
  #silent = false;
  /** Milliseconds that everything takes in each direction. */
  delay = 0;
  /** Connections that the program has made so far. */
  made = 0;
  /** Once the program has sent this many bytes on one connection, that breaks instead of the next answer. Only once. */
  breakAfter: number | null = null;
  /** As in a hotel: somebody else answers whoever connects from now on, either with a web page or at this port. */
  instead: 'page' | number | null = null;

  static async to(port: number): Promise<Wire> {
    const wire = new Wire(port);
    await wire.#listen();
    all.add(wire);
    return wire;
  }
  /** After each test, whether it was good or not. */
  static async closeAll(): Promise<void> {
    for (const wire of all) {
      all.delete(wire);
      await wire.down();
    }
  }
  private constructor(target: number) {
    this.#target = target;
    this.#server = createServer((near) => this.#join(near));
  }

  /** What the program has to connect to instead of the server. */
  get port(): number {
    return this.#port;
  }
  /** Connections that exist now. */
  get open(): number {
    return this.#sockets.size / 2;
  }
  #listen(): Promise<void> {
    return new Promise((resolve, reject) => {
      this.#server.once('error', reject);
      this.#server.listen(this.#port, '127.0.0.1', () => {
        this.#port = (this.#server.address() as AddressInfo).port;
        resolve();
      });
    });
  }
  #join(near: Socket): void {
    this.made++;
    if (this.instead === 'page') {
      this.#sockets.add(near);
      near.on('error', () => {}).on('close', () => this.#sockets.delete(near));
      near.end('HTTP/1.1 302 Found\r\nLocation: http://portal.example/\r\nContent-Length: 0\r\n\r\n');
      return;
    }
    const far = connect(this.instead ?? this.#target, host);
    let told = 0;
    const breaks = (from: Socket, bytes: number): boolean => {
      if (from === near) told += bytes;
      if (from === near || this.breakAfter === null || told < this.breakAfter) return false;
      this.breakAfter = null;
      far.destroy();
      return true;
    };
    const pass = (from: Socket, to: Socket) => {
      this.#sockets.add(from);
      from.setNoDelay(true);
      if (this.#silent) from.pause();
      from.on('data', (d: Buffer) => { if (breaks(from, d.length)) return; if (this.delay > 0) setTimeout(() => to.write(d), this.delay); else to.write(d); });
      from.on('error', () => {});
      from.on('close', () => {
        this.#sockets.delete(from);
        setTimeout(() => to.destroy(), this.delay);
      });
    };
    pass(near, far);
    pass(far, near);
  }

  /** Every connection breaks. New ones work. */
  cut(): void {
    for (const s of this.#sockets) s.destroy();
  }
  /** As if the computer had no network: what is open breaks, and nothing new comes about. */
  async down(): Promise<void> {
    if (!this.#server.listening) return;
    const closed = new Promise((done) => this.#server.close(done));
    this.cut();
    await closed;
  }
  async up(): Promise<void> {
    await this.#listen();
  }
  /** Nothing gets through any more, and nobody is told. */
  silence(): void {
    this.#silent = true;
    for (const s of this.#sockets) s.pause();
  }
  speak(): void {
    this.#silent = false;
    for (const s of this.#sockets) s.resume();
  }
  /** As after a walk to another network: what was open never answers again, and what is new works. */
  forget(): void {
    this.silence();
    this.#silent = false;
  }
}
