# Changes

What is new for people who use Postrider. `release.yml` shows the part about a version with its release.

## Next

- **A new look:** neutral greys and one clear blue in place of the green, in the light and the dark theme, in the icon
  and the tray. The corners are the same everywhere, the search and the sidebar are calmer, and green now only says that
  something is well, such as a signature that is right.

## 0.2.0

The first public version of Postrider. It works, but it is young: keep another way to your mail for now, and
[tell us](https://github.com/amantu-qbit/postrider/issues) what goes wrong.

**What it can do**

- **All your mailboxes in one inbox:** IMAP, POP3, JMAP, Microsoft 365 and Exchange. Postrider finds the servers by your
  address, or you choose every server yourself.
- **Proton Mail** through Proton Mail Bridge: Postrider finds it on your computer and asks only for the password that
  Bridge shows.
- **Calendar**, in both directions: CalDAV, Google, Microsoft 365 and JMAP. Day, week, month and agenda, repeating
  events, reminders, and invitations that go into the calendar when you accept.
- **Fast:** every click works at once, also offline. New mail is pushed to you where the server can do that.
- **Everything you need every day:** conversations, labels, stars, snooze, mute, tabs, filters, search as you type, undo
  send, send later, templates, signatures, and drafts that are the same on all devices.
- **Private:** mail is encrypted on your computer. OpenPGP and S/MIME for encryption between people. No tracking
  pictures, no telemetry.
- **Sixteen languages:** English, Arabic, Chinese (Simplified), Dutch, French, German, Hindi, Indonesian, Italian,
  Japanese, Korean, Polish, Portuguese (Brazil), Russian, Spanish and Turkish. The translations were made with AI and no
  native speaker has checked them:
  [corrections are welcome](https://github.com/amantu-qbit/postrider/blob/main/docs/TRANSLATING.md).

**What to know before you start**

- The installers are not signed yet, so Windows and macOS ask before the first start. **Windows:** *More info → Run
  anyway*. **macOS:** *System Settings → Privacy & Security → Open Anyway*.
- It has been tested most on Linux. For Windows and macOS there are automatic tests only.
- Signing in through Google or Microsoft needs a client id of your own for now. An app password works for mail at many
  providers without. See [Accounts](https://github.com/amantu-qbit/postrider/blob/main/docs/ACCOUNTS.md).
- Calendars of Google and Microsoft have only been tested against stand-ins, not with real accounts.
- Not there yet: inviting guests to your own events, and contacts from the server.
- `SHA256SUMS` has the check sums of all files. `gh attestation verify <file> -R amantu-qbit/postrider` proves that a
  file was built from this source.
