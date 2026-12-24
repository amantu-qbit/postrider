//! Who writes.

use super::rng::Rng;
use super::words;

/// Programs that write mail, each with habits of its own. Named after their kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Client {
    /// Web mail that answers above and folds the history into a quote.
    Web,
    /// Office software: "From: … Sent: …" above an unquoted history.
    Office,
    /// The mail program of a certain kind of laptop.
    Laptop,
    /// Free software with flowed text, answers below.
    Bird,
    Phone,
    /// In a terminal: plain text, answers between the lines.
    Terminal,
}

#[derive(Debug, Clone)]
pub(super) struct Person {
    pub first: String,
    /// As shown in From.
    pub name: String,
    pub address: String,
    pub client: Client,
    /// Minutes east of Greenwich.
    pub zone: i32,
    /// Lines below the name.
    pub signature: Vec<String>,
    /// Ends mails with this.
    pub goodbye: &'static str,
    pub formal: bool,
}

const ZONES: &[i32] = &[
    0, 60, 60, 60, 60, 120, 120, 180, -300, -300, -360, -480, 330, 540, 600,
];

impl Person {
    /// Acquaintance number `n` of this mailbox: the same person whenever they appear.
    pub fn contact(seed: u64, n: usize) -> Self {
        let mut rng = Rng::new(seed, &[u64::from(u32::MAX), n as u64]);
        let (first, last) = (*rng.pick(words::FIRST), *rng.pick(words::LAST));
        let at_work = rng.chance(0.5);
        let company = words::company(&mut rng);
        let (f, l) = (first.to_lowercase(), last.to_lowercase());
        let local = match rng.below(6) {
            0 => format!("{f}{}", rng.between(2, 99)),
            1 => format!("{}{l}", &f[..1]),
            2 => format!("{f}_{l}"),
            3 => f.clone(),
            _ => format!("{f}.{l}"),
        };
        let domain = if at_work {
            words::domain(&company)
        } else {
            (*rng.pick(&[
                "example.com",
                "example.org",
                "example.net",
                "mail.example.com",
                "post.example.net",
            ]))
            .to_owned()
        };
        let client = match rng.below(100) {
            0..30 => Client::Web,
            30..55 if at_work => Client::Office,
            30..55 => Client::Web,
            55..68 => Client::Laptop,
            68..78 => Client::Bird,
            78..96 => Client::Phone,
            _ => Client::Terminal,
        };
        let mut signature = Vec::new();
        if at_work && rng.chance(0.75) {
            let story = super::template::Story::new(&mut rng);
            signature.push(story.tell("[role]", &mut rng));
            signature.push(company.clone());
            if rng.chance(0.6) {
                signature.push(story.tell("[2-99] [street], [city]", &mut rng));
                // Numbers from the range that is reserved for films and examples.
                signature.push(format!("+1 555 01{}", rng.digits(2)));
            }
        }
        let formal = at_work && rng.chance(0.4);
        let goodbye = if formal {
            *rng.pick(&[
                "Kind regards,",
                "Best regards,",
                "Regards,",
                "With kind regards",
            ])
        } else {
            *rng.pick(&[
                "Best,",
                "Cheers,",
                "Thanks,",
                "Best wishes,",
                "All the best,",
                "Bye,",
                "See you,",
                "",
                "",
            ])
        };
        // Not everybody has told their mail program who they are.
        let name = match rng.below(20) {
            0 => String::new(),
            1 => first.to_owned(),
            2 => format!("{last}, {first}"),
            3 if at_work => format!("{first} {last} ({company})"),
            _ => format!("{first} {last}"),
        };
        let zone = *rng.pick(ZONES);
        Self {
            first: first.to_owned(),
            name,
            address: format!("{local}@{domain}"),
            client,
            zone,
            signature,
            goodbye,
            formal,
        }
    }

    /// The name to use in a sentence.
    pub fn called(&self) -> &str {
        if self.name.is_empty() {
            &self.address
        } else {
            &self.name
        }
    }

    pub fn mailbox(&self) -> String {
        super::mime::mailbox(&self.name, &self.address)
    }

    /// The part of the address behind the `@`.
    pub fn domain(&self) -> &str {
        self.address.rsplit('@').next().unwrap_or("example.org")
    }
}
