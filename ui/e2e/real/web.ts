// The web, as far as letters have something there: pictures, and pages for unsubscribing. The program reaches it
// through a proxy that leads every name to this one server. The certificate of the testbed is good for all names
// below `full.test`.
import { readFileSync } from 'node:fs';
import { createServer as createProxy, type IncomingHttpHeaders, type Server } from 'node:http';
import { createServer } from 'node:https';
import type { AddressInfo, Socket } from 'node:net';
import { dirname, join } from 'node:path';
import type { ProxySettings } from '../../src/lib/ipc/api.gen';
import { ca, host } from './servers';

/** 40 by 20 pixels, all of them green. */
export const picture = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAACgAAAAUCAIAAABwJOjsAAAAJElEQVR42mOQ64kaEMQwavGoxaMWj1o8avGoxaMWj1o8ciwGAIP0LK6qSkcWAAAAAElFTkSuQmCC', 'base64');

export class Web {
  readonly #proxy: Server;
  readonly #sockets = new Set<Socket>();
  /** What there is besides, by its address: a key that somebody has published, for example. */
  readonly pages = new Map<string, Buffer>();
  /** Everything that was asked for, in this order. */
  readonly asked: { method: string; url: string; headers: IncomingHttpHeaders; body: string }[] = [];
  #open: Promise<void> = Promise.resolve();
  /** Something is wrong there, and nothing can be had. */
  broken = false;

  private constructor() {
    const file = (name: string) => readFileSync(join(dirname(ca), name));
    const server = createServer({ cert: file('server.crt'), key: file('server.key') }, (request, answer) => {
      let body = '';
      request.on('data', (d: Buffer) => (body += d.toString())).on('end', () => {
        this.asked.push({ method: request.method!, url: `https://${request.headers.host}${request.url}`, headers: request.headers, body });
        const page = this.pages.get(`https://${request.headers.host}${request.url}`);
        if (page) return void answer.writeHead(200).end(page);
        const isPicture = /\.(png|jpg|gif)/.test(request.url!);
        void this.#open.then(() => {
          if (this.broken) return answer.writeHead(503).end();
          return answer.writeHead(isPicture || request.method === 'POST' ? 200 : 404, isPicture ? { 'content-type': 'image/png' } : {}).end(isPicture ? picture : undefined);
        });
      });
    });
    this.#proxy = createProxy((_, answer) => answer.writeHead(405).end()).on('connect', (_, socket: Socket, head: Buffer) => {
      this.#sockets.add(socket);
      socket.on('error', () => {}).on('close', () => this.#sockets.delete(socket));
      socket.write('HTTP/1.1 200 Connected\r\n\r\n');
      if (head.length) socket.unshift(head);
      server.emit('connection', socket);
    });
  }
  static async open(): Promise<Web> {
    const web = new Web();
    await new Promise<void>((ready) => web.#proxy.listen(0, host, ready));
    return web;
  }
  get proxy(): ProxySettings {
    return { kind: 'http', host, port: (this.#proxy.address() as AddressInfo).port, username: null, password: null };
  }
  /** From now on nothing is answered, until what this returns is called. */
  hold(): () => void {
    let go = () => {};
    this.#open = new Promise((open) => (go = open));
    return go;
  }
  close(): void {
    this.#proxy.close();
    for (const s of this.#sockets) s.destroy();
  }
}
