//! The providers, one entry each.
//!
//! An entry starts with the name and the page it was taken from: the provider's own help where there
//! is a usable one, otherwise its entry in Thunderbird's database (single facts, looked up in December
//! 2026). To correct something, open that page. Servers use their usual ports and are encrypted from
//! the start, and the user name is the whole address, unless the entry says otherwise.
//!
//! What could not be confirmed is marked with "Unconfirmed". This applies to all names in `mx`: they
//! were written down without looking them up. They belong to the provider itself, so a mistake there
//! leaves a domain unrecognised or offers the wrong provider, but no password goes to a stranger.
//! Providers whose servers could not be confirmed are not in here; they are found by asking.
//!
//! Where two providers use the same server, the first entry with it is the one that runs it.

use super::{
    Authserv::{Domain, Id, Several, WithoutId},
    Key::{ApiToken, AppPassword, Fastmail, Google, Microsoft, Password},
    Protocol::{Graph, Imap, Jmap, Pop3},
    Provider, over, provider, start_tls, tls,
};

/// Paid customers of Zoho have servers of their own. Without paying there is no IMAP.
macro_rules! zoho {
    ($top:literal) => {
        zoho!($top, "imap.zoho.", "smtp.zoho.", "pop.zoho.")
    };
    (pro $top:literal) => {
        zoho!($top, "imappro.zoho.", "smtppro.zoho.", "poppro.zoho.")
    };
    ($top:literal, $imap:literal, $smtp:literal, $pop3:literal) => {
        provider("Zoho Mail", "https://www.zoho.com/mail/help/imap-access.html")
            .imap(concat!($imap, $top)).smtp(concat!($smtp, $top)).pop3(concat!($pop3, $top))
            .password(
                "Switch on IMAP in the settings of Zoho Mail first, and use an app password if you sign in with a second factor.",
                "https://www.zoho.com/mail/help/imap-access.html",
            )
    };
}

macro_rules! ionos {
    ($top:literal, $source:literal, $older_mx:literal) => {
        provider("IONOS", $source)
            .mx(&[concat!("ionos.", $top), $older_mx])
            .imap(concat!("imap.ionos.", $top))
            .smtp(concat!("smtp.ionos.", $top))
            .pop3(concat!("pop.ionos.", $top))
    };
}

const YAHOO_KEY: &str = "Create an app password on the security page of your Yahoo account; the normal password does not work here.";
const YAHOO_KEY_PAGE: &str = "https://help.yahoo.com/kb/SLN15241.html";
const AUTHORIZATION_CODE: &str = "Switch on IMAP and SMTP in the settings of the web mail, and use the authorization code it shows instead of the password.";

#[rustfmt::skip]
pub(super) static PROVIDERS: &[Provider] = &[
    // Worldwide

    provider("Google", "https://support.google.com/mail/answer/7126229")
        .for_customers("Google Workspace")
        .domains(&["gmail.com", "googlemail.com"])
        .mx(&["google.com", "googlemail.com"])
        .imap("imap.gmail.com").smtp("smtp.gmail.com").pop3("pop.gmail.com")
        .also(&["imap.googlemail.com", "smtp.googlemail.com", "pop.googlemail.com"])
        .way(over(Imap, Google))
        .app_password(
            "Turn on 2-Step Verification for your Google account, then create an app password for this program.",
            "https://myaccount.google.com/apppasswords")
        .results_by(Id("mx.google.com")).keeps_sent(),

    provider("Outlook.com", "https://support.microsoft.com/en-us/outlook/pop-imap-and-smtp-settings-for-outlook-com")
        .for_customers("Outlook.com")
        .domains(&[
            "outlook.com", "hotmail.com", "live.com", "msn.com", "windowslive.com", "livemail.tw",
            "outlook.at", "outlook.be", "outlook.cl", "outlook.cz", "outlook.de", "outlook.dk", "outlook.es",
            "outlook.fr", "outlook.hu", "outlook.ie", "outlook.in", "outlook.it", "outlook.jp", "outlook.kr",
            "outlook.lv", "outlook.my", "outlook.ph", "outlook.pt", "outlook.sa", "outlook.sg", "outlook.sk",
            "outlook.co.id", "outlook.co.il", "outlook.co.th", "outlook.com.ar", "outlook.com.au", "outlook.com.br",
            "outlook.com.gr", "outlook.com.tr", "outlook.com.vn",
            "hotmail.be", "hotmail.ca", "hotmail.cl", "hotmail.cz", "hotmail.de", "hotmail.dk", "hotmail.es",
            "hotmail.fi", "hotmail.fr", "hotmail.gr", "hotmail.hu", "hotmail.it", "hotmail.lt", "hotmail.lv",
            "hotmail.my", "hotmail.nl", "hotmail.no", "hotmail.ph", "hotmail.rs", "hotmail.se", "hotmail.sg",
            "hotmail.sk", "hotmail.co.id", "hotmail.co.il", "hotmail.co.in", "hotmail.co.jp", "hotmail.co.kr",
            "hotmail.co.th", "hotmail.co.uk", "hotmail.co.za", "hotmail.com.ar", "hotmail.com.au", "hotmail.com.br",
            "hotmail.com.hk", "hotmail.com.tr", "hotmail.com.tw", "hotmail.com.vn",
            "live.at", "live.be", "live.ca", "live.cl", "live.cn", "live.de", "live.dk", "live.fi", "live.fr",
            "live.hk", "live.ie", "live.in", "live.it", "live.jp", "live.nl", "live.no", "live.ru", "live.se",
            "live.co.jp", "live.co.kr", "live.co.uk", "live.co.za", "live.com.ar", "live.com.au", "live.com.mx",
            "live.com.my", "live.com.ph", "live.com.pt", "live.com.sg",
        ])
        .mx(&["olc.protection.outlook.com"])
        .imap("outlook.office365.com").pop3("outlook.office365.com")
        .smtp_at(start_tls("smtp-mail.outlook.com", 587))
        .also(&["outlook.office.com", "imap-mail.outlook.com", "pop-mail.outlook.com"])
        .way(over(Graph, Microsoft))
        .way(over(Imap, Microsoft)
            .hint("Switch on IMAP first, in the settings of Outlook.com under Mail, Forwarding and IMAP.")
            .help("https://support.microsoft.com/en-us/outlook/pop-imap-and-smtp-settings-for-outlook-com"))
        .results_by(WithoutId).keeps_sent(),

    provider("Microsoft 365", "https://autoconfig.thunderbird.net/v1.1/office365.com")
        .domains(&[".onmicrosoft.com"])
        .mx(&["mail.protection.outlook.com", "mx.microsoft"])
        .imap("outlook.office365.com").pop3("outlook.office365.com")
        .smtp_at(start_tls("smtp.office365.com", 587))
        .way(over(Graph, Microsoft))
        .way(over(Imap, Microsoft).hint("Your organisation has to allow IMAP and SMTP for your mailbox."))
        .results_by(WithoutId).keeps_sent(),

    provider("Yahoo Mail", "https://help.yahoo.com/kb/SLN4075.html")
        .domains(&[
            "yahoo.com", "ymail.com", "rocketmail.com", "myyahoo.com", "yahoo.ca", "yahoo.de", "yahoo.it", "yahoo.fr",
            "yahoo.es", "yahoo.se", "yahoo.co.in", "yahoo.co.uk", "yahoo.co.nz", "yahoo.com.au", "yahoo.com.ar",
            "yahoo.com.br", "yahoo.com.mx",
        ])
        .mx(&["yahoodns.net"])
        .imap("imap.mail.yahoo.com").smtp("smtp.mail.yahoo.com").pop3("pop.mail.yahoo.com")
        .also(&["export.imap.mail.yahoo.com"])
        .app_password(YAHOO_KEY, YAHOO_KEY_PAGE)
        .results_by(Domain("yahoo.com")),

    provider("AOL", "https://autoconfig.thunderbird.net/v1.1/aol.com")
        .domains(&[
            "aol.com", "aim.com", "netscape.net", "netscape.com", "compuserve.com", "cs.com", "wmconnect.com",
            "aol.de", "aol.it", "aol.fr", "aol.es", "aol.se", "aol.co.uk", "aol.co.nz", "aol.com.au", "aol.com.ar",
            "aol.com.br", "aol.com.mx",
        ])
        .mx(&["gm0.yahoodns.net"])
        .imap("imap.aol.com").smtp("smtp.aol.com").pop3("pop.aol.com")
        .app_password(
            "Create an app password on the security page of your AOL account; the normal password does not work here.",
            "https://help.aol.com/articles/how-do-i-use-other-email-applications-to-send-and-receive-my-aol-mail")
        .results_by(Domain("yahoo.com")),

    // The user name for sending is the whole address, for receiving only its first part.
    provider("iCloud", "https://support.apple.com/en-us/102525")
        .domains(&["icloud.com", "me.com", "mac.com"])
        .mx(&["mail.icloud.com"])
        .imap("imap.mail.me.com").smtp_at(start_tls("smtp.mail.me.com", 587))
        .local_part_for_receiving()
        .app_password(
            "Create an app-specific password for your Apple Account; the normal password does not work here.",
            "https://support.apple.com/en-us/102654")
        .hint_for_customers(
            "Create an app-specific password for your Apple Account, and enter your iCloud address as the user name instead of this one.")
        .results_by(Several(&["bimi.icloud.com", "dmarc.icloud.com", "dkim-verifier.icloud.com", "spf.icloud.com"])),

    // It has many more domains. They are recognised by their MX.
    provider("Fastmail", "https://www.fastmail.help/hc/en-us/articles/1500000278342")
        .domains(&["fastmail.com", "fastmail.fm"])
        .mx(&["messagingengine.com"])
        .imap("imap.fastmail.com").smtp("smtp.fastmail.com").pop3("pop.fastmail.com")
        .jmap("https://api.fastmail.com/jmap/session")
        .also(&[
            "www.fastmailusercontent.com", "eu-imap.fastmail.com", "eu-smtp.fastmail.com", "eu-pop.fastmail.com",
            "us-imap.fastmail.com", "us-smtp.fastmail.com", "us-pop.fastmail.com",
        ])
        .way(over(Jmap, Fastmail))
        .way(over(Jmap, ApiToken)
            .hint("Create an API token in the settings of Fastmail under Privacy & Security, with access to email and to sending.")
            .help("https://www.fastmail.com/help/articles/5254602856719/"))
        .app_password(
            "Create an app password in the settings of Fastmail under Privacy & Security; the Basic plan does not have them.",
            "https://www.fastmail.help/hc/en-us/articles/360058752854-App-passwords")
        .results_by(Domain("messagingengine.com")),

    // The program that it needs listens on this computer only and has a certificate it made itself.
    provider("Proton Mail", "https://proton.me/support/imap-smtp-and-pop3-setup")
        .domains(&["proton.me", "protonmail.com", "pm.me", "protonmail.ch"])
        .mx(&["protonmail.ch"])
        .imap_at(start_tls("127.0.0.1", 1143)).smtp_at(start_tls("127.0.0.1", 1025))
        .password(
            "Needs the program Proton Mail Bridge on this computer, which comes with paid plans; enter the password that Bridge shows.",
            "https://proton.me/mail/bridge")
        .keeps_sent(),

    // Unconfirmed: the servers for paid customers in Europe. In the last three regions the regular
    // ones are used, which Zoho says work for everybody.
    zoho!("com").domains(&["zoho.com", "zohomail.com"]).results_by(Id("mx.zohomail.com")),
    zoho!(pro "com").mx(&["zoho.com"]).results_by(Id("mx.zohomail.com")),
    zoho!("eu").domains(&["zoho.eu", "zohomail.eu"]),
    zoho!(pro "eu").mx(&["zoho.eu"]),
    zoho!("in").domains(&["zoho.in", "zohomail.in"]),
    zoho!(pro "in").mx(&["zoho.in"]),
    zoho!("com.au").domains(&["zoho.com.au", "zohomail.com.au"]).mx(&["zoho.com.au"]),
    zoho!("jp").domains(&["zoho.jp", "zohomail.jp"]).mx(&["zoho.jp"]),
    zoho!("cloud.ca", "imap.zoho", "smtp.zoho", "pop.zoho")
        .domains(&["zohocloud.ca", "zohomailcloud.ca"]).mx(&["zohocloud.ca"]),

    // Private and independent

    provider("Tuta", "https://tuta.com/support")
        .domains(&["tuta.com", "tutanota.com", "tutanota.de", "tutamail.com", "tuta.io", "keemail.me"])
        .mx(&["tutanota.de"])
        .closed("Tuta does not let other programs read or send its mail"),

    provider("HEY", "https://www.hey.com/faqs/")
        .domains(&["hey.com"])
        .mx(&["hey.com"])
        .closed("HEY does not let other programs read or send its mail"),

    provider("Posteo", "https://posteo.de/hilfe/wie-richte-ich-posteo-in-einem-mailprogramm-ein-pop3-imap-und-smtp")
        .domains(&[
            "posteo.de", "posteo.net", "posteo.at", "posteo.be", "posteo.ca", "posteo.ch", "posteo.cl", "posteo.co",
            "posteo.co.uk", "posteo.com", "posteo.com.br", "posteo.cr", "posteo.cz", "posteo.dk", "posteo.ee",
            "posteo.es", "posteo.eu", "posteo.fi", "posteo.gl", "posteo.gr", "posteo.hn", "posteo.hr", "posteo.hu",
            "posteo.ie", "posteo.in", "posteo.is", "posteo.it", "posteo.jp", "posteo.la", "posteo.li", "posteo.lt",
            "posteo.lu", "posteo.me", "posteo.mx", "posteo.my", "posteo.nl", "posteo.no", "posteo.nz", "posteo.org",
            "posteo.pe", "posteo.pl", "posteo.pm", "posteo.pt", "posteo.ro", "posteo.se", "posteo.sg", "posteo.si",
            "posteo.tn", "posteo.uk", "posteo.us",
        ])
        .mx(&["posteo.de"])
        .imap("posteo.de").smtp("posteo.de").pop3("posteo.de")
        .password(
            "If additional mailbox protection is switched on, create an app password in the settings of Posteo.",
            "https://posteo.de/hilfe/wie-richte-ich-posteo-in-einem-mailprogramm-ein-pop3-imap-und-smtp"),

    // The host for filters is unconfirmed; the help page has only the port.
    provider("mailbox.org", "https://kb.mailbox.org/en/private/e-mail/e-mail-configuration/")
        .domains(&["mailbox.org"])
        .mx(&["mailbox.org"])
        .imap("imap.mailbox.org").smtp("smtp.mailbox.org").pop3("pop3.mailbox.org").sieve("imap.mailbox.org")
        .password(
            "If you sign in with a second factor, create an app password in the settings of mailbox.org.",
            "https://kb.mailbox.org/en/private/e-mail/e-mail-configuration/"),

    provider("StartMail", "https://support.startmail.com/hc/en-us/articles/360006596718")
        .domains(&["startmail.com"])
        .mx(&["startmail.com"])
        .imap("imap.startmail.com").smtp("smtp.startmail.com")
        .app_password(
            "Create a device password in the settings of StartMail; the normal password does not work here.",
            "https://support.startmail.com/hc/en-us/articles/360006596718"),

    provider("Mailfence", "https://kb.mailfence.com/")
        .domains(&["mailfence.com"])
        .mx(&["mailfence.com"])
        .imap("imap.mailfence.com").smtp("smtp.mailfence.com").pop3("pop.mailfence.com")
        .password(
            "Needs a paid plan; if you sign in with a second factor, create a password for services in the settings under Account, Security.",
            "https://kb.mailfence.com/"),

    provider("Runbox", "https://help.runbox.com/email-program-settings/")
        .domains(&["runbox.com"])
        .mx(&["runbox.com"])
        .imap("mail.runbox.com").smtp("mail.runbox.com").pop3("mail.runbox.com")
        .password(
            "If you sign in with a second factor, create an app password in the settings of Runbox.",
            "https://help.runbox.com/email-program-settings/"),

    provider("Migadu", "https://www.migadu.com/guides/")
        .mx(&["migadu.com"])
        .imap("imap.migadu.com").smtp("smtp.migadu.com").pop3("pop.migadu.com"),

    provider("Purelymail", "https://support.purelymail.com/support/solutions/articles/159000430778-server-settings-imap-smtp-and-pop3")
        .domains(&["purelymail.com"])
        .mx(&["purelymail.com"])
        .imap("imap.purelymail.com").smtp("smtp.purelymail.com").pop3("pop3.purelymail.com")
        .sieve("mailserver.purelymail.com")
        .password(
            "If you sign in with a second factor, create an app password in the settings of Purelymail.",
            "https://support.purelymail.com/support/solutions/articles/159000430778-server-settings-imap-smtp-and-pop3"),

    // Unconfirmed: whether the user name is the whole address.
    provider("Disroot", "https://howto.disroot.org/en/tutorials/email/settings")
        .domains(&["disroot.org"])
        .mx(&["disroot.org"])
        .imap("disroot.org").smtp("disroot.org").pop3("disroot.org"),

    provider("Riseup", "https://riseup.net/en/email/clients")
        .domains(&["riseup.net"])
        .mx(&["riseup.net"])
        .imap("mail.riseup.net").smtp("mail.riseup.net").pop3("mail.riseup.net")
        .local_part(),

    // Companies that host domains

    ionos!("de", "https://www.ionos.de/hilfe/index.php?id=4770", "kundenserver.de"),
    ionos!("com", "https://www.ionos.com/help/email/troubleshooting-mail-basic-mail-business/troubleshooting-email-program-setup/", "1and1.com"),
    ionos!("co.uk", "https://www.ionos.co.uk/help/email/general-topics/ionos-mail-server-details-for-imap-pop3-and-smtp/", "1and1.co.uk"),

    provider("STRATO", "https://www.strato.de/faq/mail/externes-e-mail-programm-mit-strato-e-mail-adresse-nutzen/")
        .domains(&["strato.de"])
        .mx(&["rzone.de", "strato.de"])
        .imap("imap.strato.de").smtp("smtp.strato.de").pop3("pop3.strato.de"),

    provider("OVHcloud", "https://docs.ovhcloud.com/")
        .mx(&["mail.ovh.net", "ovh.net"])
        .imap("ssl0.ovh.net").smtp("ssl0.ovh.net").pop3("ssl0.ovh.net")
        .also(&["imap.mail.ovh.net", "smtp.mail.ovh.net", "pop.mail.ovh.net"]),

    provider("Gandi", "https://helpdesk.gandi.net/hc/en-us/articles/14023160625180-Email-client-setup")
        .mx(&["mail.gandi.net"])
        .imap("mail.gandi.net").smtp("mail.gandi.net").pop3("mail.gandi.net"),

    provider("Infomaniak", "https://www.infomaniak.com/en/support/faq/2427/sync-emails-across-all-your-devices")
        .domains(&["ik.me"])
        .mx(&["infomaniak.ch", "infomaniak.com"])
        .imap("mail.infomaniak.com").smtp("mail.infomaniak.com")
        .password(
            "Use the password of the mailbox, not the one of your Infomaniak account.",
            "https://www.infomaniak.com/en/support/faq/2427/sync-emails-across-all-your-devices"),

    provider("Hostinger", "https://support.hostinger.com/en/articles/1575756")
        .mx(&["hostinger.com"])
        .imap("imap.hostinger.com").smtp("smtp.hostinger.com").pop3("pop.hostinger.com"),

    provider("Titan", "https://support.titan.email/hc/en-us/articles/900000215446")
        .mx(&["titan.email"])
        .imap("imap.titan.email").smtp("smtp.titan.email")
        .password(
            "Allow other mail programs in the settings of Titan first.",
            "https://support.titan.email/hc/en-us/articles/900000215446"),

    provider("Namecheap Private Email", "https://www.namecheap.com/support/knowledgebase/article.aspx/1179/2175/")
        .mx(&["privateemail.com"])
        .imap("mail.privateemail.com").smtp("mail.privateemail.com").pop3("mail.privateemail.com")
        .app_password(
            "Allow third-party apps in the settings of Private Email, then create an app password there.",
            "https://www.namecheap.com/support/knowledgebase/article.aspx/10816/"),

    provider("GoDaddy", "https://autoconfig.thunderbird.net/v1.1/secureserver.net")
        .mx(&["secureserver.net"])
        .imap("imap.secureserver.net").smtp("smtpout.secureserver.net").pop3("pop.secureserver.net"),

    provider("Rackspace", "https://docs.rackspace.com/docs/rackspace-email-settings")
        .mx(&["emailsrvr.com"])
        .imap("secure.emailsrvr.com").smtp("secure.emailsrvr.com").pop3("secure.emailsrvr.com"),

    provider("Hetzner", "https://autoconfig.thunderbird.net/v1.1/your-server.de")
        .mx(&["your-server.de"])
        .imap("mail.your-server.de").smtp("mail.your-server.de"),

    provider("domainFACTORY", "https://autoconfig.thunderbird.net/v1.1/ispgateway.de")
        .mx(&["ispgateway.de"])
        .imap("sslin.df.eu").smtp("sslout.df.eu").pop3("sslin.df.eu"),

    provider("Aruba", "https://guide.hosting.aruba.it/email/servizi-opzionali-email/email-imap.aspx")
        .domains(&["aruba.it"])
        .mx(&["aruba.it"])
        .imap("imaps.aruba.it").smtp("smtps.aruba.it"),

    provider("Aruba PEC", "https://autoconfig.thunderbird.net/v1.1/pec.it")
        .domains(&["pec.it", "arubapec.it", "mypec.eu", "gigapec.it", "ingpec.eu"])
        .mx(&["pec.aruba.it"])
        .imap("imaps.pec.aruba.it").smtp("smtps.pec.aruba.it"),

    provider("one.com", "https://autoconfig.thunderbird.net/v1.1/one.com")
        .domains(&["one.com"])
        .mx(&["one.com"])
        .imap("imap.one.com").smtp("send.one.com"),

    // For companies. `mxhichina.com` is its older name.
    provider("Alibaba Mail", "https://help.aliyun.com/zh/document_detail/36576.html")
        .mx(&["qiye.aliyun.com", "mxhichina.com"])
        .imap("imap.qiye.aliyun.com").smtp("smtp.qiye.aliyun.com").pop3("pop.qiye.aliyun.com"),

    provider("Tencent Exmail", "https://open.work.weixin.qq.com/help?doc_id=423&helpType=exmail")
        .mx(&["mxbiz1.qq.com", "mxbiz2.qq.com"])
        .imap("imap.exmail.qq.com").smtp("smtp.exmail.qq.com")
        .also(&["hwimap.exmail.qq.com", "hwsmtp.exmail.qq.com"])
        .password(
            "If secure sign-in is switched on, use the authorization code from the settings of the web mail instead of the password.",
            "https://open.work.weixin.qq.com/help?doc_id=423&helpType=exmail"),

    // Germany, Austria, Switzerland

    provider("GMX", "https://hilfe.gmx.net/pop-imap/imap/imap-serverdaten.html")
        .domains(&["gmx.net", "gmx.de", "gmx.at", "gmx.ch", "gmx.eu", "gmx.biz", "gmx.org", "gmx.info", "mein.gmx", "mail.gmx", "email.gmx"])
        .mx(&["gmx.net"])
        .imap("imap.gmx.net").smtp("mail.gmx.net").pop3("pop.gmx.net")
        .password(
            "Allow access by POP3 and IMAP first, in the e-mail settings of GMX.",
            "https://hilfe.gmx.net/pop-imap/einschalten.html")
        .results_by(Id("gmx.net")),

    provider("GMX", "https://support.gmx.com/pop-imap/imap/server.html")
        .domains(&[
            "gmx.com", "gmx.tm", "gmx.us", "gmx.co.uk", "gmx.es", "gmx.fr", "gmx.ca", "gmx.cn", "gmx.co.in",
            "gmx.com.br", "gmx.com.my", "gmx.hk", "gmx.ie", "gmx.ph", "gmx.pt", "gmx.ru", "gmx.se", "gmx.sg", "gmx.tw",
            "gmx.com.tr", "gmx.it", "gmx.li",
        ])
        .mx(&["gmx.com"])
        .imap("imap.gmx.com").smtp("mail.gmx.com").pop3("pop.gmx.com")
        .password(
            "Allow access by POP3 and IMAP first, in the e-mail settings of GMX.",
            "https://support.gmx.com/pop-imap/toggle.html")
        .results_by(Id("gmx.net")),

    provider("WEB.DE", "https://hilfe.web.de/pop-imap/imap/imap-serverdaten.html")
        .domains(&["web.de"])
        .mx(&["web.de"])
        .imap("imap.web.de").smtp("smtp.web.de").pop3("pop3.web.de").local_part()
        .password(
            "Allow access by POP3 and IMAP first, in the e-mail settings of WEB.DE.",
            "https://hilfe.web.de/pop-imap/einschalten.html")
        .results_by(Id("web.de")),

    // Nearly two hundred domains; the others are recognised by their MX.
    provider("mail.com", "https://support.mail.com/pop-imap/setting-up-pop-imap.html")
        .domains(&[
            "mail.com", "email.com", "usa.com", "post.com", "europe.com", "consultant.com", "engineer.com", "dr.com",
            "myself.com", "iname.com", "writeme.com", "techie.com", "cheerful.com", "accountant.com", "asia.com",
            "london.com", "linuxmail.org", "lawyer.com", "programmer.net", "musician.org",
        ])
        .mx(&["mail.com"])
        .imap("imap.mail.com").smtp("smtp.mail.com").pop3("pop.mail.com")
        .password(
            "Needs a Premium account, with POP3 and IMAP switched on in the e-mail settings of mail.com.",
            "https://support.mail.com/pop-imap/setting-up-pop-imap.html"),

    provider("T-Online", "https://www.telekom.de/hilfe/apps-dienste/e-mail/einstellungen/posteingang-postausgang-server")
        .domains(&["t-online.de", "magenta.de"])
        .mx(&["t-online.de"])
        .imap("secureimap.t-online.de").smtp("securesmtp.t-online.de").pop3("securepop.t-online.de")
        .app_password(
            "Set an e-mail password with Telekom; the password of the web mail does not work here.",
            "https://www.telekom.de/hilfe/apps-dienste/e-mail/programme/passwort-verwalten"),

    provider("freenet", "https://kundenservice.freenet.de/faq/e-mail-client-mail/einstellungen-serverdaten-fuer-alle-e-mail-programme/")
        .domains(&["freenet.de"])
        .mx(&["freenet.de"])
        .imap("mx.freenet.de").smtp("mx.freenet.de").pop3("mx.freenet.de")
        .password(
            "Switch on POP3 and IMAP first, in the settings of freenet Mail.",
            "https://kundenservice.freenet.de/faq/e-mail-client-mail/pop3-imap-und-smtp-aktivieren/"),

    provider("1&1", "https://autoconfig.thunderbird.net/v1.1/online.de")
        .domains(&[
            "online.de", "onlinehome.de", "sofortstart.de", "sofort-start.de", "sofortsurf.de", "sofort-surf.de",
            "go4more.de",
        ])
        .imap("imap.1und1.de").smtp("smtp.1und1.de").pop3("pop.1und1.de"),

    provider("Vodafone", "https://autoconfig.thunderbird.net/v1.1/vodafonemail.de")
        .domains(&["vodafonemail.de", "vodafone.de", "arcor.de", "kabelmail.de"])
        .imap("imap.vodafonemail.de").smtp("smtp.vodafonemail.de").pop3("pop3.vodafonemail.de"),

    provider("A1", "https://autoconfig.thunderbird.net/v1.1/a1.net")
        .domains(&["a1.net", "aon.at"])
        .imap("securemail.a1.net").smtp_at(start_tls("securemail.a1.net", 587)),

    provider("Swisscom Bluewin", "https://autoconfig.thunderbird.net/v1.1/bluewin.ch")
        .domains(&["bluewin.ch", "bluemail.ch"])
        .mx(&["bluewin.ch"])
        .imap("imaps.bluewin.ch").smtp("smtpauths.bluewin.ch").pop3("pop3s.bluewin.ch"),

    // France, Belgium, the Netherlands

    provider("Orange", "https://assistance.orange.fr/ordinateurs-peripheriques/installer-et-utiliser/l-utilisation-du-mail-et-du-cloud/mail-orange/le-mail-orange-nouvelle-version/parametrer-la-boite-mail/mail-orange-comment-acceder-a-sa-boite-mail-orange-depuis-une-application-ou-un-logiciel-de-messagerie-non-fourni-par-orange_434630-964290")
        .domains(&["orange.fr", "wanadoo.fr"])
        .mx(&["orange.fr"])
        .imap("imap.orange.fr").smtp("smtp.orange.fr").pop3("pop.orange.fr")
        .app_password(
            "Allow other mail programs in the settings of your Orange mailbox, and use the password you set for them there.",
            "https://assistance.orange.fr/ordinateurs-peripheriques/installer-et-utiliser/l-utilisation-du-mail-et-du-cloud/mail-orange/le-mail-orange-nouvelle-version/parametrer-la-boite-mail/mail-orange-comment-acceder-a-sa-boite-mail-orange-depuis-une-application-ou-un-logiciel-de-messagerie-non-fourni-par-orange_434630-964290"),

    // The hint is from forums, not from Free.
    provider("Free", "https://assistance.free.fr/articles/configurer-de-maniere-avancee-mon-logiciel-de-messagerie-609")
        .domains(&["free.fr"])
        .mx(&["free.fr"])
        .imap("imap.free.fr").smtp("smtp.free.fr").pop3("pop.free.fr").local_part()
        .password(
            "To send, switch on authenticated SMTP in your Free account first.",
            "https://assistance.free.fr/articles/configurer-de-maniere-avancee-mon-logiciel-de-messagerie-609"),

    provider("SFR", "https://autoconfig.thunderbird.net/v1.1/sfr.fr")
        .domains(&["sfr.fr", "neuf.fr", "club-internet.fr"])
        .mx(&["sfr.fr"])
        .imap("imap.sfr.fr").smtp("smtp.sfr.fr").pop3("pop.sfr.fr"),

    provider("La Poste", "https://aide.laposte.net/contents/comment-parametrer-un-logiciel-de-messagerie-pour-envoyer-et-recevoir-mes-courriers-electroniques")
        .domains(&["laposte.net"])
        .mx(&["laposte.net"])
        .imap("imap.laposte.net").smtp("smtp.laposte.net").pop3("pop.laposte.net").local_part(),

    provider("Telenet", "https://www2.telenet.be/residential/nl/klantenservice/internet/e-mail/e-mail-instellen.html")
        .domains(&["telenet.be"])
        .mx(&["telenet.be"])
        .imap("imap.telenet.be").smtp_at(start_tls("smtp.telenet.be", 587)).pop3("pop.telenet.be"),

    provider("Proximus", "https://autoconfig.thunderbird.net/v1.1/skynet.be")
        .domains(&["proximus.be", "skynet.be", "belgacom.net", "kidcity.be"])
        .imap("imap.proximus.be").smtp_at(start_tls("relay.proximus.be", 587)).pop3("pop.proximus.be"),

    provider("Ziggo", "https://www.ziggo.nl/klantenservice/e-mail/")
        .domains(&[
            "ziggo.nl", "ziggomail.com", "home.nl", "casema.nl", "chello.nl", "upcmail.nl", "quicknet.nl", "multiweb.nl",
            "zinders.nl", "zeggis.nl", "zeggis.com", "razcall.nl", "razcall.com", "hahah.nl",
        ])
        .mx(&["ziggo.nl"])
        .imap("imap.ziggo.nl").smtp_at(start_tls("smtp.ziggo.nl", 587)).pop3("pop.ziggo.nl"),

    provider("KPN", "https://www.kpn.com/service/internet/e-mail/instellen-laptop-pc.htm")
        .domains(&[
            "kpnmail.nl", "kpnplanet.nl", "planet.nl", "hetnet.nl", "xs4all.nl", "telfort.nl", "wxs.nl", "freeler.nl",
            "tiscali.nl", "tiscalimail.nl", "tip.nl", "on.nl", "snelnet.net", "onsbrabantnet.nl", "onsmail.nl",
            "onsnet.nu", "onsneteindhoven.nl", "onsnetnuenen.nl",
        ])
        .mx(&["kpnmail.nl"])
        .imap("imap.kpnmail.nl").smtp("smtp.kpnmail.nl").pop3("pop.kpnmail.nl"),

    // Italy, Portugal

    provider("Libero", "https://aiuto.libero.it/articolo/mail/parametri-di-configurazione-per-il-client-di-posta/")
        .domains(&["libero.it", "iol.it", "blu.it", "inwind.it", "giallo.it"])
        .mx(&["libero.it"])
        .imap("imapmail.libero.it").smtp("smtp.libero.it").pop3("popmail.libero.it")
        .password(
            "If Password Sicura is switched on, create an app password in the settings of Libero Mail.",
            "https://aiuto.libero.it/articolo/mail/parametri-di-configurazione-per-il-client-di-posta/"),

    provider("Virgilio", "https://aiuto.virgilio.it/articolo/mail/configurare-virgilio-mail-con-client-di-posta-imap-e-smtp/")
        .domains(&["virgilio.it"])
        .mx(&["virgilio.it"])
        .imap("in.virgilio.it").smtp("out.virgilio.it").pop3("in.virgilio.it"),

    provider("TIM", "https://www.tim.it/assistenza/assistenza-tecnica/mail/configurazione/protocolli-posta")
        .domains(&["tim.it"])
        .mx(&["tim.it"])
        .imap_at(start_tls("imap.tim.it", 143)).smtp_at(start_tls("smtp.tim.it", 587)).pop3_at(start_tls("pop.tim.it", 110)),

    provider("Alice", "https://www.tim.it/assistenza/assistenza-tecnica/mail/configurazione/protocolli-posta")
        .domains(&["alice.it"])
        .mx(&["alice.it"])
        .imap_at(start_tls("in.alice.it", 143)).smtp_at(start_tls("out.alice.it", 587)).pop3_at(start_tls("in.alice.it", 110)),

    provider("Tiscali", "https://autoconfig.thunderbird.net/v1.1/tiscali.it")
        .domains(&["tiscali.it"])
        .mx(&["tiscali.it"])
        .imap("imap.tiscali.it").smtp("smtp.tiscali.it").pop3("pop.tiscali.it"),

    provider("Fastweb", "https://autoconfig.thunderbird.net/v1.1/fastwebnet.it")
        .domains(&["fastwebnet.it"])
        .mx(&["fastwebnet.it"])
        .imap("imap.fastwebnet.it").smtp_at(start_tls("smtp.fastwebnet.it", 587)).pop3("pop.fastwebnet.it"),

    provider("SAPO", "https://autoconfig.thunderbird.net/v1.1/sapo.pt")
        .domains(&["sapo.pt", "sapo.cv", "sapo.ao", "sapo.mz", "sapo.tl", "meo.pt"])
        .mx(&["sapo.pt"])
        .imap("imap.sapo.pt").smtp("smtp.sapo.pt").pop3("pop.sapo.pt"),

    // Central and eastern Europe

    provider("Seznam", "https://napoveda.seznam.cz/cz/email/imap-pop3-smtp/")
        .domains(&["seznam.cz", "email.cz", "post.cz", "spoluzaci.cz"])
        .mx(&["seznam.cz"])
        .imap("imap.seznam.cz").smtp("smtp.seznam.cz").pop3("pop3.seznam.cz"),

    provider("WP Poczta", "https://autoconfig.thunderbird.net/v1.1/wp.pl")
        .domains(&["wp.pl"])
        .mx(&["wp.pl"])
        .imap("imap.wp.pl").smtp("smtp.wp.pl").pop3("pop3.wp.pl").local_part()
        .password(
            "Switch on IMAP in the settings of WP Poczta first, and with two-step sign-in create a password for mail programs there.",
            "https://pomoc.wp.pl/"),

    provider("o2 Poczta", "https://pomoc.o2.pl/jak-skonfigurowac-program-pocztowy")
        .domains(&["o2.pl", "go2.pl", "tlen.pl", "prokonto.pl"])
        .mx(&["o2.pl", "tlen.pl"])
        .imap("poczta.o2.pl").smtp("poczta.o2.pl").pop3("poczta.o2.pl").local_part()
        .password(
            "Switch on IMAP in the settings of o2 Poczta first, and with two-step sign-in create a password for mail programs there.",
            "https://pomoc.o2.pl/aktywacja-dostepu-dla-programow-pocztowych"),

    provider("Onet Poczta", "https://pomoc.poczta.onet.pl/baza-wiedzy/konfiguracja-poczty-w-programie-mozilla-thunderbird/")
        .domains(&[
            "onet.pl", "onet.eu", "op.pl", "vp.pl", "poczta.onet.pl", "poczta.onet.eu", "vip.onet.pl", "onet.com.pl",
            "autograf.pl", "buziaczek.pl", "amorki.pl", "republika.pl", "adres.pl", "cyberia.pl", "opoczta.pl",
            "pseudonim.pl", "spoko.pl",
        ])
        .mx(&["onet.pl"])
        .imap("imap.poczta.onet.pl").smtp("smtp.poczta.onet.pl").pop3("pop3.poczta.onet.pl"),

    provider("Interia", "https://pomoc.poczta.interia.pl/programy-pocztowe/news-parametry-do-konfiguracji-programow-pocztowych,nId,2136275")
        .domains(&["interia.pl"])
        .mx(&["interia.pl"])
        .imap("poczta.interia.pl").smtp("poczta.interia.pl").pop3("poczta.interia.pl")
        .password(
            "Allow mail programs in the settings of Interia Poczta first.",
            "https://pomoc.poczta.interia.pl/programy-pocztowe/news-parametry-do-konfiguracji-programow-pocztowych,nId,2136275"),

    provider("UKR.NET", "https://wiki.ukr.net/manageimapaccess")
        .domains(&["ukr.net"])
        .mx(&["ukr.net"])
        .imap("imap.ukr.net").smtp("smtp.ukr.net")
        .app_password(
            "Switch on IMAP in the security settings of UKR.NET, and use the password that it makes for mail programs.",
            "https://wiki.ukr.net/manageimapaccess"),

    provider("Yandex Mail", "https://yandex.ru/support/yandex-360/customers/mail/ru/mail-clients/others")
        .domains(&["yandex.ru", "yandex.com", "ya.ru", "yandex.by", "yandex.kz", "yandex.ua", "yandex.net", "narod.ru"])
        .mx(&["yandex.net", "yandex.ru"])
        .imap("imap.yandex.com").smtp("smtp.yandex.com").pop3("pop.yandex.com")
        .also(&["imap.yandex.ru", "smtp.yandex.ru", "pop.yandex.ru"])
        .app_password(
            "Allow mail programs in the settings of Yandex Mail, and create an app password in Yandex ID.",
            "https://yandex.ru/support/yandex-360/customers/mail/ru/mail-clients/others"),

    provider("Mail.ru", "https://help.mail.ru/mail/mailer/popsmtp")
        .domains(&["mail.ru", "inbox.ru", "list.ru", "bk.ru", "corp.mail.ru"])
        .mx(&["mail.ru"])
        .imap("imap.mail.ru").smtp("smtp.mail.ru").pop3("pop.mail.ru")
        .app_password(
            "Create a password for external applications in your Mail.ru account; the normal password does not work here.",
            "https://help.mail.ru/mail/security/protection/external")
        .results_by(Id("mxs.mail.ru")),

    provider("Rambler", "https://autoconfig.thunderbird.net/v1.1/rambler.ru")
        .domains(&["rambler.ru"])
        .mx(&["rambler.ru"])
        .imap("imap.rambler.ru").smtp("smtp.rambler.ru").pop3("pop.rambler.ru"),

    provider("Inbox.lv", "https://help.inbox.lv/?keyword=email_clients_settings")
        .domains(&["inbox.lv"])
        .mx(&["inbox.lv"])
        .imap("mail.inbox.lv").smtp("mail.inbox.lv").pop3("mail.inbox.lv")
        .app_password(
            "Switch on access by POP3 and IMAP in the settings of Inbox.lv, and use the password for mail programs from there.",
            "https://help.inbox.lv/?keyword=email_clients_access"),

    // United Kingdom, Denmark

    provider("BT", "https://www.bt.com/help/email")
        .domains(&["btinternet.com", "btopenworld.com", "talk21.com"])
        .imap("mail.btinternet.com").smtp("mail.btinternet.com").pop3("mail.btinternet.com"),

    provider("Sky", "https://autoconfig.thunderbird.net/v1.1/sky.com")
        .domains(&["sky.com"])
        .imap("imap.tools.sky.com").smtp("smtp.tools.sky.com").pop3("pop.tools.sky.com")
        .app_password(
            "Create an app password for your Sky Yahoo Mail; the normal password does not work here.",
            "https://www.sky.com/sky-yahoo-mail/manage-apps"),

    provider("Virgin Media", "https://www.virginmedia.com/help/virgin-media-mail-email-settings")
        .domains(&["virginmedia.com"])
        .mx(&["virginmedia.com"])
        .imap("imap.virginmedia.com").smtp("smtp.virginmedia.com").pop3("pop3.virginmedia.com")
        .app_password(
            "Create an app password in the My Virgin Media app, under Account settings; the normal password does not work here.",
            "https://www.virginmedia.com/help/virgin-media-mail-email-settings"),
    provider("Virgin Media", "https://autoconfig.thunderbird.net/v1.1/blueyonder.co.uk")
        .domains(&["blueyonder.co.uk"])
        .imap("imap4.blueyonder.co.uk").smtp("smtp.blueyonder.co.uk").pop3("pop3.blueyonder.co.uk")
        .app_password(
            "Create an app password in the My Virgin Media app, under Account settings; the normal password does not work here.",
            "https://www.virginmedia.com/help/virgin-media-mail-email-settings"),
    provider("Virgin Media", "https://autoconfig.thunderbird.net/v1.1/ntlworld.com")
        .domains(&["ntlworld.com"])
        .imap("imap.ntlworld.com").smtp("smtp.ntlworld.com").pop3("pop3.ntlworld.com")
        .app_password(
            "Create an app password in the My Virgin Media app, under Account settings; the normal password does not work here.",
            "https://www.virginmedia.com/help/virgin-media-mail-email-settings"),
    provider("Virgin Media", "https://autoconfig.thunderbird.net/v1.1/virgin.net")
        .domains(&["virgin.net"])
        .imap("imap4.virgin.net").smtp("smtp.virgin.net").pop3("pop.virgin.net")
        .app_password(
            "Create an app password in the My Virgin Media app, under Account settings; the normal password does not work here.",
            "https://www.virginmedia.com/help/virgin-media-mail-email-settings"),

    provider("YouSee", "https://autoconfig.thunderbird.net/v1.1/mail.dk")
        .domains(&["mail.dk"])
        .imap("imap.mail.dk").smtp_at(start_tls("asmtp.mail.dk", 587)).pop3("pop3.mail.dk"),

    // North America

    // Mailboxes moved to Yahoo until the end of 2026. Nothing tells from outside whether one has.
    provider("Xfinity", "https://help.yahoo.com/kb/SLN36803.html")
        .domains(&["comcast.net"])
        .mx(&["comcast.net"])
        .imap("imap.comcast.net").smtp("smtp.comcast.net").pop3("mail.comcast.net")
        .way(over(Imap, AppPassword)
            .at(tls("imap.mail.yahoo.com", 993), tls("smtp.mail.yahoo.com", 465))
            .hint("Xfinity mail has moved to Yahoo: create an app password on the security page of your Yahoo account.")
            .help("https://help.yahoo.com/kb/SLN36803.html"))
        .password(
            "Only for mailboxes that have not moved to Yahoo: allow third-party access in the security settings of Xfinity mail first.",
            "https://www.xfinity.com/support/articles/third-party-email-access"),

    provider("AT&T", "https://www.att.com/support/article/email-support/KM1010523/")
        .domains(&[
            "att.net", "sbcglobal.net", "bellsouth.net", "ameritech.net", "pacbell.net", "swbell.net", "currently.com",
            "flash.net", "nvbell.net", "prodigy.net", "snet.net", "wans.net",
        ])
        .imap("imap.mail.att.net").smtp("smtp.mail.att.net").pop3("inbound.att.net")
        .also(&["outbound.att.net"])
        .app_password(
            "Create a secure mail key in your AT&T profile; the normal password does not work here.",
            "https://www.att.com/support/article/email-support/KM1240462/"),

    provider("Verizon", "https://help.aol.com/articles/how-do-i-set-up-other-email-applications-to-send-and-receive-my-verizon-net-mail")
        .domains(&["verizon.net"])
        .imap("imap.aol.com").smtp("smtp.aol.com").pop3("pop.aol.com")
        .app_password(
            "Create an app password on the security page of your AOL account; the normal password does not work here.",
            "https://help.aol.com/articles/how-do-i-set-up-other-email-applications-to-send-and-receive-my-verizon-net-mail"),

    provider("Cox", "https://autoconfig.thunderbird.net/v1.1/cox.net")
        .domains(&["cox.net"])
        .imap("imap.mail.yahoo.com").smtp("smtp.mail.yahoo.com").pop3("pop.mail.yahoo.com")
        .app_password(YAHOO_KEY, YAHOO_KEY_PAGE),

    // Port 587 is encrypted from the start here, which is unusual.
    provider("Spectrum", "https://www.spectrum.net/support/internet/mobile-email-setup")
        .domains(&["charter.net", "spectrum.net", "bresnan.net"])
        .mx(&["charter.net"])
        .imap("mobile.charter.net").smtp_at(tls("mobile.charter.net", 587)).pop3("mobile.charter.net"),
    provider("Spectrum", "https://autoconfig.thunderbird.net/v1.1/rr.com")
        .domains(&["rr.com", ".rr.com"])
        .imap("mail.twc.com").smtp_at(start_tls("mail.twc.com", 587)).pop3("mail.twc.com"),

    provider("EarthLink", "https://help.earthlink.net/portal/en/kb/articles/email-server-settings")
        .domains(&["earthlink.net", "mindspring.com", "ix.netcom.com", "peoplepc.com"])
        .mx(&["earthlink.net"])
        .imap("imap.earthlink.net").smtp_at(start_tls("smtpauth.earthlink.net", 587)).pop3("pop.earthlink.net"),

    provider("CenturyLink", "https://autoconfig.thunderbird.net/v1.1/centurylink.net")
        .domains(&["centurylink.net", "embarqmail.com", "myctl.net"])
        .mx(&["centurylink.net"])
        .imap("mail.centurylink.net").smtp_at(start_tls("smtp.centurylink.net", 587)).pop3("pop.centurylink.net"),

    provider("Bell", "https://support.bell.ca/internet/email/manually-update-bell-mail-program-settings")
        .domains(&["bell.net", "sympatico.ca"])
        .imap("imap.bell.net").smtp_at(start_tls("smtphm.sympatico.ca", 587)).pop3("pophm.sympatico.ca"),

    provider("Rogers", "https://ca.help.yahoo.com/kb/rogers/SLN4075.html")
        .domains(&["rogers.com"])
        .imap("imap.mail.yahoo.com").smtp("smtp.mail.yahoo.com").pop3("pop.mail.yahoo.com")
        .app_password(
            "Create an app password on the security page of your Rogers Yahoo account; the normal password does not work here.",
            "https://ca.help.yahoo.com/kb/rogers/SLN15241.html"),

    // South America

    provider("UOL", "https://autoconfig.thunderbird.net/v1.1/uol.com.br")
        .domains(&["uol.com.br"])
        .mx(&["uol.com.br"])
        .imap("imap.uol.com.br").smtp_at(start_tls("smtps.uol.com.br", 587)).pop3("pop3.uol.com.br").local_part()
        .password(
            "Switch on IMAP first, in the settings of the UOL web mail.",
            "https://sac.uol.com.br/info/primeiros_passos/config_mozillathunderbird.jhtm"),

    provider("BOL", "https://autoconfig.thunderbird.net/v1.1/bol.com.br")
        .domains(&["bol.com.br"])
        .mx(&["bol.com.br"])
        .imap("imap.bol.com.br").smtp("smtps.bol.com.br").pop3("pop3.bol.com.br").local_part(),

    provider("Terra", "https://servicos.terra.com.br/para-voce/terra-mail/ajuda/configurando-outlook/")
        .domains(&["terra.com.br"])
        .mx(&["terra.com.br"])
        .imap("imap.terra.com.br").smtp_at(start_tls("smtp.terra.com.br", 587)),

    // Asia and the Pacific

    provider("Yahoo! JAPAN Mail", "https://support.yahoo-net.jp/PccMail/s/article/H000007321")
        .domains(&["yahoo.co.jp", "ymail.ne.jp"])
        .mx(&["mail.yahoo.co.jp"])
        .imap("imap.mail.yahoo.co.jp").smtp("smtp.mail.yahoo.co.jp").pop3("pop.mail.yahoo.co.jp")
        .password(
            "Allow access by other programs first, with IMAP, POP and SMTP, in the settings of the web mail.",
            "https://support.yahoo-net.jp/PccMail/s/article/H000007321"),

    // It has no IMAP for these addresses.
    provider("OCN", "https://autoconfig.thunderbird.net/v1.1/ocn.ne.jp")
        .domains(&["ocn.ne.jp", "ocn.ad.jp"])
        .pop3("pop.ocn.ne.jp").smtp("smtp.ocn.ne.jp")
        .way(over(Pop3, Password)),
    provider("BIGLOBE", "https://autoconfig.thunderbird.net/v1.1/biglobe.ne.jp")
        .domains(&["biglobe.ne.jp"])
        .pop3("mail.biglobe.ne.jp").smtp("mail.biglobe.ne.jp")
        .way(over(Pop3, Password)),

    provider("Naver", "https://help.naver.com/service/30029/contents/21342?osType=PC&lang=ko")
        .domains(&["naver.com"])
        .mx(&["naver.com"])
        .imap("imap.naver.com").smtp("smtp.naver.com").pop3("pop.naver.com")
        .app_password(
            "Switch on IMAP and SMTP in the settings of Naver Mail, and create an application password for your Naver account.",
            "https://help.naver.com/service/30029/contents/21342?osType=PC&lang=ko"),

    provider("Kakao Mail", "https://cs.daum.net/faq/2482/67411.html")
        .domains(&["kakao.com"])
        .mx(&["kakao.com"])
        .imap("imap.kakao.com").smtp("smtp.kakao.com")
        .app_password(
            "Switch on IMAP in the settings of Kakao Mail and 2-step verification for your account, then create an app password.",
            "https://cs.daum.net/faq/2482/67411.html"),

    provider("Daum Mail", "https://cs.daum.net/faq/43/9234.html")
        .domains(&["daum.net", "hanmail.net"])
        .mx(&["daum.net", "hanmail.net"])
        .imap("imap.daum.net").smtp("smtp.daum.net").pop3("pop.daum.net")
        .app_password(
            "Switch on IMAP in the settings of Daum Mail and 2-step verification for your account, then create an app password.",
            "https://cs.daum.net/faq/43/9234.html"),

    provider("QQ Mail", "https://service.mail.qq.com/")
        .domains(&["qq.com", "vip.qq.com", "foxmail.com"])
        .imap("imap.qq.com").smtp("smtp.qq.com")
        .app_password(AUTHORIZATION_CODE, "https://service.mail.qq.com/"),

    provider("163 Mail", "https://autoconfig.thunderbird.net/v1.1/163.com")
        .domains(&["163.com"])
        .imap("imap.163.com").smtp("smtp.163.com")
        .app_password(AUTHORIZATION_CODE, "https://help.mail.163.com/"),
    provider("126 Mail", "https://autoconfig.thunderbird.net/v1.1/126.com")
        .domains(&["126.com"])
        .imap("imap.126.com").smtp("smtp.126.com")
        .app_password(AUTHORIZATION_CODE, "https://help.mail.163.com/"),
    provider("yeah.net Mail", "https://autoconfig.thunderbird.net/v1.1/yeah.net")
        .domains(&["yeah.net"])
        .imap("imap.yeah.net").smtp("smtp.yeah.net")
        .app_password(AUTHORIZATION_CODE, "https://help.mail.163.com/"),

    provider("Sina Mail", "https://help.sina.com.cn/comquestiondetail/view/1566/")
        .domains(&["sina.com"])
        .imap("imap.sina.com").smtp("smtp.sina.com").pop3("pop.sina.com")
        .app_password(AUTHORIZATION_CODE, "https://help.sina.com.cn/comquestiondetail/view/1566/"),
    provider("Sina Mail", "https://help.sina.com.cn/comquestiondetail/view/1566/")
        .domains(&["sina.cn"])
        .imap("imap.sina.cn").smtp("smtp.sina.cn")
        .app_password(AUTHORIZATION_CODE, "https://help.sina.com.cn/comquestiondetail/view/1566/"),
    provider("Sina Mail", "https://help.sina.com.cn/comquestiondetail/view/1566/")
        .domains(&["vip.sina.com"])
        .imap("imap.vip.sina.com").smtp("smtp.vip.sina.com")
        .app_password(AUTHORIZATION_CODE, "https://help.sina.com.cn/comquestiondetail/view/1566/"),

    // POP3 only.
    provider("Rediffmail", "https://autoconfig.thunderbird.net/v1.1/rediffmail.com")
        .domains(&["rediffmail.com"])
        .pop3("pop.rediffmail.com").smtp("smtp.rediffmail.com")
        .way(over(Pop3, Password).hint("Access by mail programs may need a paid plan at Rediffmail.")),

    provider("Telstra", "https://www.telstra.com.au/support/category/email/telstra-mail/recommended-email-settings-for-telstra-mail")
        .domains(&["bigpond.com", "bigpond.net.au", "telstra.com", "bigpond.net"])
        .imap("imap.telstra.com").smtp("smtp.telstra.com").pop3("pop.telstra.com"),

    provider("Xtra Mail", "https://www.spark.co.nz/help/get-more/xtra/xtra-mail-setup/")
        .domains(&["xtra.co.nz"])
        .imap("imap.xtra.co.nz").smtp("send.xtra.co.nz").pop3("pop3.xtra.co.nz"),
];
