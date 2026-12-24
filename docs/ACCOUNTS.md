# Setting up accounts

Most providers work with your address and a password or an app password. Postrider says which one it needs and where to
get it.

## Google

Works at once with an [app password](https://support.google.com/accounts/answer/185833).

To sign in through the browser instead, Postrider needs a client id of your own: *Settings → Accounts*.

## Microsoft 365 and Outlook.com

Microsoft allows signing in only through the browser, and only for registered programs. Register one in the
[Entra admin center](https://entra.microsoft.com) as a public client with the redirect address `http://localhost`, and
enter its client id in *Settings → Accounts*.

An Exchange server in your company needs none of this.

## Proton Mail

Proton encrypts mail in a way of its own. Other programs get it through
[Proton Mail Bridge](https://proton.me/mail/bridge), a program from Proton that comes with the paid plans.

1. Install Bridge, start it and sign in there.
2. In Postrider, enter your address, or choose *Proton Mail (with Bridge)*. Postrider finds Bridge by itself.
3. Enter the password that Bridge shows: choose your account there and look under *Mailbox details*. It is not the
   password of your Proton account.

Bridge has to run whenever Postrider gets or sends mail. If it does not, the account says so, and goes on within
seconds of its start. New folders are made inside *Folders*, because Proton allows them nowhere else.

Bridge makes its certificate itself. Postrider accepts exactly that one, only on this computer, and asks you if it
changes. If Bridge uses other ports than 1143 and 1025, choose *Bridge uses other ports*.

## Choosing the servers yourself

*Choose the servers yourself* in the first step leads to a form without any search. It takes IMAP, POP3, JMAP, Exchange
and Microsoft Graph. Ports follow the encryption, and the server for sending and the user name follow what you enter,
until you change them. Your provider lists the settings, usually under "IMAP" or "mail programs".

A password is sent without encryption only to a program on this computer.

## Calendars

Calendars have a permission of their own, which Postrider asks for only when you want to see them.

* **Google**: switch on the *CalDAV API* in the same project, and add the scope
  `https://www.googleapis.com/auth/calendar`. With an app password Google does not give out calendars.
* **Microsoft**: add the permission `Calendars.ReadWrite` to the same registration.
* **Other providers** need no preparation. If the calendars are at another server than the mail, Postrider shows its name and
  asks before it signs in there.

## Why your own client id?

Both companies register programs by their publisher. A program that comes as source code has nobody to do that for
everyone. Whoever builds packages can put ids in at build time:

| Setting | |
|:--|:--|
| `POSTRIDER_GOOGLE_CLIENT_ID`, `POSTRIDER_GOOGLE_CLIENT_SECRET` | an OAuth client of the type "Desktop app" |
| `POSTRIDER_MICROSOFT_CLIENT_ID` | a public client with the redirect address `http://localhost` |
