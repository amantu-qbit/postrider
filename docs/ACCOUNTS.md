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

## Why your own client id?

Both companies register programs by their publisher. A program that comes as source code has nobody to do that for
everyone. Whoever builds packages can put ids in at build time:

| Setting | |
|:--|:--|
| `POSTRIDER_GOOGLE_CLIENT_ID`, `POSTRIDER_GOOGLE_CLIENT_SECRET` | an OAuth client of the type "Desktop app" |
| `POSTRIDER_MICROSOFT_CLIENT_ID` | a public client with the redirect address `http://localhost` |
