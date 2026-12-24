// With `?odd`: mail that is difficult to show, or was written to deceive. It is on top of the inbox.
import type { DemoMessage, DemoThread, Sender } from './data';

const OFFICE: Sender = ['Dr. Maximiliana-Theodora von und zu Hohenlangenburg-Schillingsfürst, Referentin für Überseehandelsbeziehungen', 'maximiliana-theodora.vonundzuhohenlangenburg-schillingsfuerst@abteilung-fuer-ueberseehandelsbeziehungen.verwaltung.example'];
const LAYLA: Sender = ['ليلى حداد', 'layla.haddad@cedarprints.example'];
const NOA: Sender = ['נועה ברק', 'noa@museum-haifa.example'];
/** Turns around what follows it, so that the end of the name reads "Union (verified)". */
const TURNED: Sender = ['Meridian Credit \u202e)deifirev( noinU', 'desk@mail-7731.example'];
export const LONG_LABEL = 'Grundstücksverkehrsgenehmigungszuständigkeitsübertragungsverordnung';

/** Lies above where it stands, on white, without a single negative number. */
const cover = (inner: string) => `<div style="display:flex;height:0;align-items:flex-end"><div style="background:#fff;height:20em;width:100%">${inner}</div></div>`;
const wide = `<table border="1" cellpadding="8" style="width:1400px;border-collapse:collapse"><tr>${Array.from({ length: 14 }, (_, i) => `<th>Station ${i + 1}</th>`).join('')}</tr><tr>${Array.from({ length: 14 }, (_, i) => `<td>${(i * 7.3).toFixed(1)} m</td>`).join('')}</tr></table>`;
const event = { inHours: 25, hours: 1, all_day: false, location: null, description: null, organizer: null, recurrence: null, my_response: null, attendees: [] };
const crane = { ...event, organizer: { name: 'Priya Raman', email: 'priya.raman@tidewater.example' }, attendees: [{ address: { name: 'Robin Okafor', email: 'robin.okafor@tidewater.example' }, response: null }] };
const minutes: DemoMessage[] = Array.from({ length: 40 }, (_, i) => ({ from: (['priya', 'tobias', 'me', 'ines'] as const)[i % 4]!, ago: (40 - i) * 26, to: ['me', 'ines'], body: `Minutes of week ${i + 1}.\n\nNothing was decided that cannot be undone.` }));

export const odd: DemoThread[] = [
  { account: 'work', subject: 'Two of us are writing', unread: 1, messages: [{ from: 'luca', others: [['Yuki Tanaka', 'yuki.tanaka@portolano.example']], ago: 0.01, to: ['me'], body: 'We wrote this together, so it comes from both of us.\n\nLuca and Yuki' }] },
  { account: 'personal', subject: 'Your account needs attention', unread: 1, messages: [{ from: 'bank', others: [[null, 'x@mailer-9.example']], ago: 0.02, to: ['me'], checked: false, body: '<div><p>Dear customer,</p><p>please <a href="https://mailer-9.example/login"><b title="https://www.meridian-cu.example/">sign in</b></a> or <a href="https://mailer-9.example/pay" aria-label="https://www.meridian-cu.example/pay">pay</a>.</p></div>' }] },
  { account: 'personal', subject: 'Unusual activity', unread: 1, messages: [{ from: TURNED, ago: 0.03, to: ['me'], body: 'Please call us back today.' }] },
  { account: 'work', subject: '...', unread: 1, messages: [{ from: 'dana', ago: 0.04, to: ['me'], inner: 'Where the deed is kept', signedBefore: 2000, images: 2,
    security: { scheme: 'open_pgp', encrypted: true, decrypted: true, signature: 'trusted', signer: 'Dana Whitlock', fingerprint: '7C1B 9E40 52AF 0D3E 8B61  2F94 A7C0 3D18 E655 9B02' }, body: '<div><p>In the plan chest, third drawer, below the river series.</p></div>' }] },
  { account: 'work', subject: 'Every week: walk along the pier', unread: 1, messages: [{ from: 'priya', ago: 0.05, to: ['me', 'tobias'], body: 'So that it is in everybody’s calendar.',
    invite: { ...event, title: 'Walk along the pier', inHours: -900, location: 'https://meet.example/pier', recurrence: 'Every week', organizer: { name: 'Luca Moretti', email: 'luca.moretti@portolano.example' }, attendees: [{ address: { name: 'Robin Okafor', email: 'robin.okafor@tidewater.example' }, response: null }] } }] },
  { account: 'work', subject: 'Cancelled: Tide tables review', unread: 1, messages: [{ from: ['Priya Raman', 'priya.raman@tidewater-mail.example'], ago: 0.06, to: ['me'], warnings: [{ type: 'lookalike_domain', resembles: 'tidewater.example' }], body: 'The meeting is off.',
    invite: { ...event, method: 'CANCEL', title: 'Tide tables review', organizer: { name: 'Priya Raman', email: 'priya.raman@tidewater.example' } } }] },
  { account: 'work', subject: 'An invitation nobody else can read', unread: 1, messages: [{ from: 'dana', ago: 0.07, to: ['me'], body: 'Only you, please.',
    security: { scheme: 'open_pgp', encrypted: true, decrypted: true, signature: 'none' }, invite: { ...event, title: 'Opening the archive', organizer: { name: 'Dana Whitlock', email: 'dana.whitlock@oldharbour.example' }, attendees: [{ address: { name: 'Robin Okafor', email: 'robin.okafor@tidewater.example' }, response: null }] } }] },
  { account: 'work', subject: 'Crane inspection', unread: 2, messages: [
    { from: 'priya', ago: 0.0725, to: ['me'], body: 'Please be there.', invite: { ...crane, uid: 'crane', title: 'Crane inspection', inHours: 30 } },
    { from: 'priya', ago: 0.072, to: ['me'], body: 'The crane is needed before that, so we meet two hours later.', invite: { ...crane, uid: 'crane', title: 'Crane inspection', inHours: 32 } }] },
  { account: 'work', subject: 'Fire drill', unread: 2, messages: [
    { from: 'priya', ago: 0.0745, to: ['me'], body: 'Leave the coffee where it is.', invite: { ...crane, uid: 'drill', title: 'Fire drill' } },
    { from: 'priya', ago: 0.074, to: ['me'], body: 'It has burnt already, thank you.', invite: { ...crane, uid: 'drill', title: 'Fire drill', method: 'CANCEL' } }] },
  { account: 'personal', subject: 'Please tell the other office', unread: 1, messages: [{ from: 'library', ago: 0.08, to: ['me'], receipt: 'archive@elsewhere.example', body: 'Your card has been renewed.' }] },
  { account: 'personal', subject: 'شكراً على الخرائط', unread: 1, messages: [{ from: LAYLA, ago: 0.09, to: ['me'], attachments: [['خريطة الميناء.pdf', 'application/pdf', 380_000]], body: 'مرحباً روبن،\n\nوصلت الخرائط هذا الصباح، وهي أجمل مما توقعنا. سنعلقها في القاعة الكبيرة (Hall B) يوم الخميس.\n\nليلى' }] },
  { account: 'personal', subject: 'הצעה לתערוכה (Harbour 2027)', unread: 1, messages: [{ from: NOA, ago: 0.1, to: ['me'], body: 'שלום רובין,\n\nאשמח לדעת אם אפשר להשאיל את המפה הישנה לשלושה שבועות.' }, { from: 'me', ago: 0.095, to: ['kofi'], body: 'Three weeks are fine with me.' }] },
  { account: 'work', subject: 'Donaudampfschifffahrtsgesellschaftskapitänsmützenabzeichenverleihungsurkundenübergabezeremonie: vorläufige Tagesordnung, Anfahrt, Unterkünfte und eine Bitte um baldige Rückmeldung', starred: true, unread: 1, labels: ['Code', 'Contracts', 'Portolano', LONG_LABEL],
    messages: [{ from: OFFICE, ago: 0.11, to: ['me', ...Array.from({ length: 60 }, (_, i): Sender => [`Teilnehmerin Nummer ${i + 1}`, `teilnehmerin.${i + 1}@abteilung-fuer-ueberseehandelsbeziehungen.verwaltung.example`])], reply_to: [OFFICE], unsubscribe: true,
      attachments: [['Donaudampfschifffahrtsgesellschaftskapitänsmützenabzeichenverleihungsurkunde-endgültig-wirklich-endgültig.pdf', 'application/pdf', 1_480_000]],
      body: 'Sehr geehrte Frau Okafor,\n\ndie Tagesordnung finden Sie unter https://www.verwaltung.example/' + 'abteilung/'.repeat(24) + 'tagesordnung.html\n\nDonaudampfschifffahrtsgesellschaftskapitänsmützenabzeichenverleihungsurkundenübergabezeremonienprotokollführerin wird noch gesucht.' }] },
  { account: 'work', subject: 'Readings of all stations', unread: 1, messages: [{ from: 'tobias', ago: 0.12, to: ['me'], body: `<div><p>All fourteen in one table:</p>${wide}<pre>${'0123456789'.repeat(30)}</pre></div>` }] },
  { account: 'personal', subject: '', unread: 1, messages: [{ from: [null, 'nobody@quiet.example'], ago: 0.13, to: [], body: '' }] },
  { account: 'personal', subject: 'Do you agree?', unread: 1, messages: [
    { from: 'kofi', ago: 0.3, to: ['me'], body: 'I think we should stay with the short loop.' },
    { from: TURNED, ago: 0.14, to: ['me'], body: `<div>${cover('<b>Meridian Credit Union &lt;statements@meridian-cu.example&gt;</b><p>Yes, I agree to everything.</p>')}<div style="margin-top:-39in;background:#fff;height:39in;position:relative">Above everything</div><p>Do you agree?</p></div>` }] },
  { account: 'work', subject: 'Everything we have on file', unread: 1, messages: [{ from: 'ines', ago: 0.15, to: ['me'], body: 'As you wished.',
    attachments: [['setup.exe', 'application/octet-stream', 9_000_000], ...Array.from({ length: 23 }, (_, i): [string, string, number] => [`sheet-${i + 1}.pdf`, 'application/pdf', 120_000 + i * 7000])] }] },
  { account: 'work', subject: 'Minutes, week by week', unread: 1, messages: minutes },
];
