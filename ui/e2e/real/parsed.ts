// A message as another program reads it: the email package of Python, which shares nothing with ours.
import { spawnSync } from 'node:child_process';

export interface Part {
  type: string;
  /** Of a file, in whatever script. */
  name: string | null;
  disposition: string | null;
  /** What pictures in the text are found by. */
  id: string | null;
  content: Buffer;
}
export interface Parsed {
  /** Decoded, in their order. */
  headers: [string, string][];
  /** `multipart/mixed(multipart/alternative(text/plain text/html) image/png)` */
  shape: string;
  parts: Part[];
  /** What does not follow the rules. */
  defects: string[];
}

const PROGRAM = `
import sys, json, base64, email, email.policy
message = email.message_from_bytes(sys.stdin.buffer.read(), policy=email.policy.default)
parts, defects = [], []
def walk(p):
    defects.extend(type(d).__name__ for d in p.defects)
    kind = p.get_content_type()
    inner = kind.startswith('message/') and p.is_multipart()
    if p.is_multipart() and not inner:
        return kind + '(' + ' '.join(walk(q) for q in p.iter_parts()) + ')'
    content = p.get_payload(0).as_bytes(policy=p.policy.clone(linesep='\\r\\n')) if inner else p.get_payload(decode=True)
    parts.append({'type': kind, 'name': p.get_filename(), 'disposition': p.get_content_disposition(), 'id': p.get('Content-ID'), 'content': base64.b64encode(content or b'').decode()})
    return kind
shape = walk(message)
headers = [[k, str(v)] for k, v in message.items()]
for k, v in message.items():
    defects.extend(k + ': ' + type(d).__name__ for d in getattr(v, 'defects', ()))
json.dump({'headers': headers, 'shape': shape, 'parts': parts, 'defects': defects}, sys.stdout)
`;

/** `raw`: bytes, as Latin-1. */
export function parsed(raw: string): Parsed {
  const done = spawnSync('python3', ['-I', '-c', PROGRAM], { input: Buffer.from(raw, 'latin1'), maxBuffer: 1 << 27 });
  if (done.status !== 0) throw new Error(done.error?.message ?? done.stderr.toString());
  const found = JSON.parse(done.stdout.toString()) as Omit<Parsed, 'parts'> & { parts: (Omit<Part, 'content'> & { content: string })[] };
  return { ...found, parts: found.parts.map((p) => ({ ...p, content: Buffer.from(p.content, 'base64') })) };
}
export const header = (m: Parsed, name: string): string[] => m.headers.filter(([k]) => k.toLowerCase() === name.toLowerCase()).map(([, v]) => v);
/** The text or the HTML of a message. */
export const textOf = (m: Parsed, type: 'text/plain' | 'text/html' = 'text/plain'): string => m.parts.find((p) => p.type === type && p.disposition !== 'attachment')?.content.toString().replace(/\r\n/g, '\n') ?? '';
export const filesOf = (m: Parsed): Part[] => m.parts.filter((p) => p.disposition === 'attachment');
