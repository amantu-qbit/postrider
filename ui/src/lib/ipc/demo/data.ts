// Content of the demo. All people, companies and addresses are invented; the domains are reserved
// for examples and cannot receive mail.
import type { Category, Invite, Security, Warning } from '../api.gen';

export const ME = { name: 'Robin Okafor', personal: 'robin@okafor.example', work: 'robin.okafor@tidewater.example' };

export const people = {
  ines: ['Ines Carvalho', 'ines.carvalho@tidewater.example'],
  tobias: ['Tobias Lindgren', 'tobias.lindgren@tidewater.example'],
  priya: ['Priya Raman', 'priya.raman@tidewater.example'],
  hanna: ['Hanna Weiss', 'hanna@weiss-druck.example'],
  kofi: ['Kofi Mensah', 'kofi@mensah.example'],
  amara: ['Amara Okafor', 'amara@okafor.example'],
  luca: ['Luca Moretti', 'luca.moretti@portolano.example'],
  yuki: ['Yuki Tanaka', 'yuki.tanaka@portolano.example'],
  dana: ['Dana Whitlock', 'dana.whitlock@oldharbour.example'],
  library: ['City Library', 'loans@citylibrary.example'],
  rail: ['Coastline Rail', 'tickets@coastline-rail.example'],
  parcel: ['Swiftbox', 'track@swiftbox.example'],
  bank: ['Meridian Credit Union', 'statements@meridian-cu.example'],
  kitchen: ['The Slow Kitchen', 'letters@slowkitchen.example'],
  garden: ['Fern & Field', 'hello@fernandfield.example'],
  code: ['Codeberry', 'notifications@codeberry.example'],
  circles: ['Circles', 'updates@circles.example'],
  power: ['Harbour Energy', 'billing@harbourenergy.example'],
  climbing: ['Boulder Barn', 'news@boulderbarn.example'],
  mapping: ['Open Mapping List', 'discuss@openmapping.example'],
  fake: ['Meridian Credit Union', 'secure-login@meridian-cu-verify.example'],
} as const satisfies Record<string, readonly [string, string]>;
export type Person = keyof typeof people | 'me';
/** Somebody who is not in the address book: name and address as they stand in the message. */
export type Sender = readonly [name: string | null, email: string];

export interface DemoMessage {
  from: Person | Sender;
  /** Further authors in the same line. */
  others?: Sender[];
  /** Hours before "now". */
  ago: number;
  /** Paragraphs separated by blank lines, or complete HTML if it starts with `<`. */
  body: string;
  to?: (Person | Sender)[];
  cc?: Person[];
  reply_to?: Sender[];
  attachments?: [name: string, mime: string, size: number][];
  /** Those of them that are messages themselves, by the name of the file. */
  enclosed?: Record<string, DemoMessage & { subject: string }>;
  security?: Partial<Security>;
  /** The subject inside the encryption. */
  inner?: string;
  /** Signed this many hours before it was sent. */
  signedBefore?: number;
  /** `false`: the checks of the mail server failed. */
  checked?: false;
  warnings?: Warning[];
  /** `uid`: several messages can be about the same event. */
  invite?: Omit<Invite, 'uid' | 'method' | 'part' | 'start' | 'end' | 'in_calendar'> & { inHours: number; hours: number; method?: string; uid?: string };
  /** Asks to be told here that the message was read. */
  receipt?: string;
  images?: number;
  trackers?: number;
  unsubscribe?: boolean;
}
export interface DemoThread {
  account: 'personal' | 'work';
  subject: string;
  category?: Category;
  labels?: string[];
  starred?: boolean;
  important?: boolean;
  unread?: number;
  place?: 'inbox' | 'archive' | 'junk' | 'trash' | 'sent';
  /** Came back from being snoozed this many hours ago. */
  returned?: number;
  messages: DemoMessage[];
}

const button = (label: string, color: string) =>
  `<p style="margin:24px 0"><a href="https://www.slowkitchen.example/read" style="background:${color};color:#fff;padding:12px 22px;border-radius:6px;text-decoration:none;font-weight:600">${label}</a></p>`;
const letter = (bg: string, head: string, inner: string, foot: string) =>
  `<div style="background:${bg};padding:28px 12px;font-family:Georgia,serif;color:#2b2a27"><table role="presentation" align="center" width="560" style="max-width:100%;margin:0 auto;background:#fff;border-radius:8px" cellpadding="0" cellspacing="0"><tr><td style="padding:32px 36px"><div style="font-size:26px;line-height:1.2;margin-bottom:18px">${head}</div>${inner}</td></tr></table><div style="text-align:center;font:12px sans-serif;color:#7d786c;padding:18px">${foot}</div></div>`;

export const threads: DemoThread[] = [
  {
    account: 'work', subject: 'Harbour chart, second proof', labels: ['Portolano'], starred: true, important: true, unread: 2,
    messages: [
      { from: 'hanna', ago: 27, to: ['me'], cc: ['ines'], attachments: [['harbour-proof-1.pdf', 'application/pdf', 4_812_000]],
        body: 'Hi Robin,\n\nthe first proof is attached. The depth contours print cleanly down to 0.1 mm, but the blue for the shallows comes out greener than on screen. That is the uncoated paper, not the file.\n\nTwo options: we shift the cyan by about 6 %, or we move to the coated stock you had for the river series. Same price either way.\n\nHanna' },
      { from: 'me', ago: 25, to: ['hanna'], cc: ['ines'],
        body: 'Thank you, that is quick.\n\nLet us stay with the uncoated paper. It is going to be folded in the rain. Please shift the cyan, and could you also check the small type around the lighthouse? I set it at 5.5 pt and I am no longer sure that was wise.' },
      { from: 'hanna', ago: 3.2, to: ['me'], cc: ['ines'],
        attachments: [['harbour-proof-2.pdf', 'application/pdf', 4_905_000], ['cyan-comparison.jpg', 'image/jpeg', 812_000]],
        body: 'Second proof attached, with the cyan moved by 6 %. The comparison photo was taken in daylight next to the window.\n\nThe type at the lighthouse is readable, but only just. I would go to 6 pt and save someone a pair of glasses.\n\nIf I have your OK by Thursday noon, it goes on the press on Friday.' },
      { from: 'ines', ago: 0.4, to: ['me', 'hanna'],
        body: 'Second proof looks right to me. +1 for 6 pt.\n\nRobin, the final call is yours. I am on the train until two, then at my desk.' },
    ],
  },
  {
    account: 'personal', subject: 'Saturday?', unread: 1, important: true,
    messages: [
      { from: 'kofi', ago: 6, to: ['me'], body: 'The forecast has changed its mind again and says dry until four. Shall we do the short loop around the headland? I would bring soup.' },
      { from: 'me', ago: 5.5, to: ['kofi'], body: 'Soup decides it. Ten at the lower car park?' },
      { from: 'kofi', ago: 1.1, to: ['me'], body: 'Ten is good. Amara says she is coming too if somebody lends her boots, size 39. She also says I am not allowed to describe the loop as short again after last time.' },
    ],
  },
  {
    account: 'work', subject: 'Invitation: Tide tables review', unread: 1, labels: ['Portolano'],
    messages: [{ from: 'priya', ago: 2.4, to: ['me', 'tobias', 'ines'],
      body: 'I went through the harmonics for the eastern stations and three of them disagree with the published tables by more than ten minutes. I would like to look at them together before we typeset anything.\n\nNo preparation needed, I will bring the plots.',
      invite: { title: 'Tide tables review', inHours: 25, hours: 1, all_day: false, location: 'Small meeting room', description: null,
        organizer: { name: 'Priya Raman', email: 'priya.raman@tidewater.example' }, recurrence: null, my_response: null,
        attendees: [
          { address: { name: 'Robin Okafor', email: 'robin.okafor@tidewater.example' }, response: null },
          { address: { name: 'Tobias Lindgren', email: 'tobias.lindgren@tidewater.example' }, response: 'accepted' },
          { address: { name: 'Ines Carvalho', email: 'ines.carvalho@tidewater.example' }, response: 'tentative' },
        ] } }],
  },
  {
    account: 'work', subject: 'Contract for the archive project', labels: ['Contracts'], unread: 1,
    messages: [{ from: 'dana', ago: 4.1, to: ['me'], receipt: 'dana.whitlock@oldharbour.example', attachments: [['agreement-draft-3.pdf', 'application/pdf', 288_000]],
      security: { scheme: 'open_pgp', encrypted: true, decrypted: true, signature: 'trusted', signer: 'Dana Whitlock', fingerprint: '7C1B 9E40 52AF 0D3E 8B61  2F94 A7C0 3D18 E655 9B02' },
      body: 'Dear Robin,\n\nplease find the third draft attached. The two changes you asked for are in sections 4 (scans are delivered at 600 dpi) and 7 (you may show up to twelve sheets on your own site).\n\nThe archive would like to sign before the end of the month. Let me know whether anything still stands in the way.\n\nKind regards\nDana Whitlock\nOld Harbour Archive' }],
  },
  {
    account: 'personal', subject: 'Your journey on Saturday: Millbrook to Saltmarsh', category: 'updates', labels: ['Travel'], unread: 1,
    messages: [{ from: 'rail', ago: 7.5, to: ['me'], attachments: [['ticket-QX7M2.pdf', 'application/pdf', 96_000]], images: 1,
      body: letter('#e9eff5', 'Your ticket is ready', '<table width="100%" style="font:15px sans-serif;border-collapse:collapse"><tr><td style="padding:10px 0;border-bottom:1px solid #e4e4e4">Millbrook Central</td><td align="right" style="border-bottom:1px solid #e4e4e4"><b>08:42</b>, platform 3</td></tr><tr><td style="padding:10px 0;border-bottom:1px solid #e4e4e4">Saltmarsh</td><td align="right" style="border-bottom:1px solid #e4e4e4"><b>09:31</b></td></tr><tr><td style="padding:10px 0">Coach 4, seat 22, window</td><td align="right">QX7M2</td></tr></table><p style="font:14px/1.5 sans-serif;color:#555">Show the attached ticket on your phone. Bicycles need a separate reservation.</p>', 'Coastline Rail, Station Road 1, Millbrook') }],
  },
  {
    account: 'personal', subject: 'On patience, and a pot of beans', category: 'promotions', unread: 1,
    messages: [{ from: 'kitchen', ago: 8.8, to: ['me'], images: 3, trackers: 1, unsubscribe: true,
      body: letter('#f3ecdf', 'On patience, and a pot of beans', '<p style="font-size:17px;line-height:1.6">Good beans ask for very little. Water, salt, an onion cut in half, and an afternoon in which you have something else to do.</p><p style="font-size:17px;line-height:1.6">This week: why soaking matters less than you were told, a salad that improves overnight, and a reader from the islands who cooks hers on the ashes of the evening fire.</p>' + button('Read the letter', '#8c4a2f'), 'You receive this letter because you signed up at slowkitchen.example. Unsubscribe at any time.') }],
  },
  {
    account: 'work', subject: '[tilemill] Coastline simplification drops small islands (#418)', category: 'updates', labels: ['Code'], unread: 3,
    messages: [
      { from: 'code', ago: 30, to: ['me'], body: 'tobias opened this issue.\n\nWith a tolerance of 40 m, islands with fewer than four vertices after simplification disappear completely. For a nautical chart that is not a cosmetic problem.\n\nSteps: run the export for sheet 12 and look for the two skerries north-east of the pier.' },
      { from: 'code', ago: 22, to: ['me'], body: 'priya commented.\n\nConfirmed. We could keep the smallest enclosing triangle for anything that was a polygon in the source. A test with the sheet 12 data would be good.' },
      { from: 'code', ago: 9.3, to: ['me'], body: 'tobias pushed 2 commits.\n\n4be1d02 Keep degenerate rings as triangles\nc09a7f1 Add sheet 12 regression test\n\nAll checks have passed.' },
    ],
  },
  {
    account: 'personal', subject: 'Unusual sign-in: confirm your account within 24 hours', unread: 1, category: 'updates',
    messages: [{ from: 'fake', ago: 10.2, to: ['me'], images: 2,
      warnings: [{ type: 'forged_sender' }, { type: 'lookalike_domain', resembles: 'meridian-cu.example' }],
      body: '<div style="font-family:Arial,sans-serif;max-width:560px"><p>Dear customer,</p><p>we noticed an unusual sign-in to your account. To avoid suspension, please confirm your details within 24 hours.</p><p><a href="https://meridian-cu-verify.example/login" style="background:#1b3f8b;color:#fff;padding:10px 18px;text-decoration:none">https://www.meridian-cu.example/login</a></p><p>Meridian Security Team</p></div>' }],
  },
  {
    account: 'personal', subject: 'Photos from grandmother’s album', labels: ['Family'], starred: true,
    messages: [
      { from: 'amara', ago: 52, to: ['me'], attachments: [['album-01.jpg', 'image/jpeg', 2_310_000], ['album-02.jpg', 'image/jpeg', 2_120_000], ['album-03.jpg', 'image/jpeg', 1_980_000], ['album-04.jpg', 'image/jpeg', 2_450_000]],
        body: 'I finally scanned the first pages. Number three must be the house before they built the porch, and I am fairly certain the child with the enormous hat is Uncle Femi.\n\nThere are eleven more pages. Mum wants prints for everybody.' },
      { from: 'me', ago: 48, to: ['amara'], body: 'That is unmistakably his expression.\n\nI can clean up the scans and order prints. Can you send me the rest at full size?' },
    ],
  },
  {
    account: 'personal', subject: 'Parcel arriving tomorrow between 10 and 12', category: 'updates',
    messages: [{ from: 'parcel', ago: 13, to: ['me'], images: 1, body: '<div style="font-family:Arial,sans-serif;max-width:540px"><h2 style="color:#d35400;margin:0 0 12px">Arriving tomorrow</h2><p>Your parcel from <b>Quill &amp; Rule</b> is on its way.</p><p style="background:#fdf2e9;padding:14px;border-radius:6px"><b>10:00 to 12:00</b><br>Leave with neighbour: allowed</p></div>' }],
  },
  {
    account: 'work', subject: 'Lunch talk: how the old pilots drew fog',
    messages: [
      { from: 'luca', ago: 29, to: ['ines', 'tobias', 'priya', 'me'], body: 'Yuki found a set of pilot books from the 1840s in which fog is drawn as fine diagonal hatching over the coastline, denser where it settles longest. Nobody has written about it as far as we can tell.\n\nWe would love to show you. Would a lunch next week work? We bring the books, you bring the lunch.' },
      { from: 'tobias', ago: 28, to: ['luca', 'ines', 'priya', 'me'], body: 'Yes, please. Tuesday or Wednesday?' },
      { from: 'yuki', ago: 26.5, to: ['tobias', 'ines', 'priya', 'me'], body: 'Wednesday suits us better. The books may leave the reading room from noon to three, with a chaperone. That would be me.' },
    ],
  },
  {
    account: 'work', subject: 'Re: Projection for the northern sheets', labels: ['Portolano'],
    messages: [
      { from: 'tobias', ago: 77, to: ['me', 'priya'], body: 'Before we commit: with the current projection the northernmost sheet is stretched by almost 4 %. Nobody will measure it, but the coast looks tired.\n\nA conic projection with two standard parallels would bring that below 0.5 %.' },
      { from: 'priya', ago: 75, to: ['tobias', 'me'], body: 'Agreed on the conic. It costs us one afternoon, since the labels have to be placed again.' },
      { from: 'me', ago: 74, to: ['tobias', 'priya'], body: 'One afternoon is cheap. Let us do it.' },
    ],
  },
  {
    account: 'personal', subject: 'Your statement for November is available', category: 'updates', labels: ['Money'],
    messages: [{ from: 'bank', ago: 98, to: ['me'], attachments: [['statement-november.pdf', 'application/pdf', 141_000]], body: 'Hello Robin,\n\nyour statement for November is attached. You can also find it under Documents after signing in.\n\nWe never ask for your password by e-mail.\n\nMeridian Credit Union' }],
  },
  {
    account: 'personal', subject: 'Three books are due on Friday', returned: 0.6, unread: 1,
    messages: [{ from: 'library', ago: 31, to: ['me'], body: 'The following loans are due on Friday:\n\nThe Shape of Rivers\nA Field Guide to Lichens\nLetters from the Lighthouse\n\nThe first two can be renewed. The third has been reserved by another reader.' }],
  },
  {
    account: 'personal', subject: 'Bare-root season: 20 % off hedging plants', category: 'promotions', unread: 1,
    messages: [{ from: 'garden', ago: 33, to: ['me'], images: 6, trackers: 2, unsubscribe: true, body: letter('#e6efe4', 'Plant while the soil still sleeps', '<p style="font:16px/1.6 sans-serif">Hawthorn, hazel, dog rose and field maple, lifted this week and sent within a day.</p><p style="font:16px/1.6 sans-serif">20 % off all bare-root hedging until Sunday.</p>' + button('See the plants', '#3f6b3a'), 'Fern &amp; Field, Mill Lane, Upper Saltmarsh') }],
  },
  {
    account: 'personal', subject: 'Kofi shared 14 photos with you', category: 'social', unread: 1,
    messages: [{ from: 'circles', ago: 35, to: ['me'], images: 4, trackers: 1, unsubscribe: true, body: '<div style="font-family:Arial,sans-serif;max-width:520px"><p><b>Kofi Mensah</b> added 14 photos to the album <b>Headland, autumn</b>.</p><p><a href="https://circles.example/a/882">Open album</a></p></div>' }],
  },
  {
    account: 'work', subject: '[openmapping] Release candidate for the symbol set', category: 'forums',
    messages: [
      { from: 'mapping', ago: 55, to: ['me'], unsubscribe: true, body: 'Hello all,\n\nthe release candidate of the symbol set is ready for testing. The buoy symbols now follow both regional conventions, and every icon has a variant that survives being printed at 3 mm.\n\nPlease report problems before the 10th.' },
      { from: 'mapping', ago: 50, to: ['me'], unsubscribe: true, body: 'Tested on two sheets. The anchor and the ferry are hard to tell apart below 4 mm. Everything else is a clear step forward, thank you.' },
    ],
  },
  {
    account: 'personal', subject: 'New routes on the slab wall', category: 'promotions',
    messages: [{ from: 'climbing', ago: 60, to: ['me'], images: 2, trackers: 1, unsubscribe: true, body: '<div style="font-family:Arial,sans-serif;max-width:520px"><h2>Eleven new problems</h2><p>We reset the slab wall on Monday. The green ones are friendlier than they look. The white ones are not.</p></div>' }],
  },
  {
    account: 'personal', subject: 'Meter reading received', category: 'updates', labels: ['Money'],
    messages: [{ from: 'power', ago: 122, to: ['me'], body: 'Thank you. We have received your meter reading of 18 402 kWh. Your next bill will be based on it.' }],
  },
  {
    account: 'work', subject: 'Shelf space', messages: [
      { from: 'ines', ago: 101, to: ['me', 'tobias', 'priya'], body: 'The plan chest is full. Before we buy a second one: does anybody still need the river series test prints from the spring?' },
      { from: 'priya', ago: 100, to: ['ines', 'me', 'tobias'], body: 'Not me. The kindergarten next door would take them for drawing paper.' },
      { from: 'me', ago: 99.5, to: ['ines', 'priya', 'tobias'], body: 'Kindergarten. Best possible ending for them.' }],
  },
  {
    account: 'personal', subject: 'Boots', place: 'sent', messages: [
      { from: 'me', ago: 0.9, to: ['amara'], body: 'Kofi says you need boots for Saturday, size 39. Mine are 40, with thick socks they should do. I will bring them.' }],
  },
  {
    account: 'personal', subject: 'You have been selected!!! Claim your prize', place: 'junk', unread: 1, messages: [
      { from: 'fake', ago: 40, to: ['me'], images: 9, trackers: 3, body: 'CONGRATULATIONS! You are our lucky visitor number 1 000 000. Reply with your address and bank details to claim your prize.' }],
  },
  {
    account: 'work', subject: 'Notes from the shore walk', place: 'archive', labels: ['Portolano'], starred: true, messages: [
      { from: 'priya', ago: 200, to: ['me'], attachments: [['shore-walk.gpx', 'application/gpx+xml', 64_000], ['What we found.eml', 'message/rfc822', 6_400]],
        enclosed: {
          'What we found.eml': {
            subject: 'What we found', from: 'luca', ago: 204, to: ['priya'], cc: ['yuki'], images: 1, attachments: [['The slipway in 1987.eml', 'message/rfc822', 3_100]],
            body: '<p>Hello Priya,</p><p>the slipway is gone. Only the <b>iron rail</b> is left, and that is under water at high tide.</p><p><a href="https://portolano.example/walk">The whole walk</a> takes about three hours.</p><p>Luca</p>',
            enclosed: { 'The slipway in 1987.eml': { subject: 'The slipway in 1987', from: 'yuki', ago: 320, to: ['luca'], body: 'It was still in use then: the sheet of that year shows a boat house next to it.' } },
          },
        }, body: 'Track and notes attached. The slipway marked on the 1987 sheet no longer exists, and the footpath now runs on the landward side of the dunes.\n\nThe bench is still there. It is a very good bench.' }],
  },
];

/** Raw material for older mail, so that lists are long enough to scroll. */
export const filler: { from: Person; account: 'personal' | 'work'; category: Category; subjects: string[]; body: string }[] = [
  { from: 'code', account: 'work', category: 'updates', body: 'All checks have passed. The branch can be merged.', subjects: ['[tilemill] Label collision on narrow channels (#{n})', '[tilemill] Speed up hillshade rendering (#{n})', '[tilemill] Export: wrong legend in landscape format (#{n})', '[tilemill] Update projection library (#{n})'] },
  { from: 'priya', account: 'work', category: 'primary', body: 'Updated numbers are in the shared folder. Nothing dramatic, two stations moved by a minute.', subjects: ['Numbers for sheet {n}', 'Question about sheet {n}', 'Depth soundings, batch {n}'] },
  { from: 'tobias', account: 'work', category: 'primary', body: 'Done and pushed. Have a look when you find a quiet moment.', subjects: ['Sheet {n} is ready for review', 'Contours for sheet {n}', 'Small fix for sheet {n}'] },
  { from: 'kitchen', account: 'personal', category: 'promotions', body: 'This week: broth, bread, and what to do with the last of the plums.', subjects: ['Letter no. {n}: bread for people with other things to do', 'Letter no. {n}: a drawer full of lentils', 'Letter no. {n}: the quiet virtues of cabbage'] },
  { from: 'library', account: 'personal', category: 'updates', body: 'Your loan has been renewed.', subjects: ['Loan renewed', 'Your reservation is ready to collect'] },
  { from: 'parcel', account: 'personal', category: 'updates', body: 'Your parcel was delivered to the agreed place.', subjects: ['Delivered: parcel {n}', 'Your parcel {n} is on its way'] },
  { from: 'circles', account: 'personal', category: 'social', body: 'Open Circles to see what is new.', subjects: ['Amara commented on your photo', 'Kofi added {n} photos', 'You have {n} new notifications'] },
  { from: 'mapping', account: 'work', category: 'forums', body: 'See the archive for the complete discussion.', subjects: ['[openmapping] Digest, issue {n}', '[openmapping] Fonts with proper tabular figures?', '[openmapping] Meeting notes {n}'] },
  { from: 'kofi', account: 'personal', category: 'primary', body: 'Same time as always? I will bring the thermos.', subjects: ['Thursday', 'Climbing?', 'That book I mentioned'] },
  { from: 'amara', account: 'personal', category: 'primary', body: 'Call me when you are home, nothing urgent. Mum says hello.', subjects: ['Call me later', 'Recipe', 'Sunday lunch'] },
];
