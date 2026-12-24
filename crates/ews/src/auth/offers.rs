//! What a server offers in `WWW-Authenticate`.

/// The ways to sign in that a response lists.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Offers {
    /// With the server's part of the handshake, once it has begun.
    pub ntlm: Option<Option<String>>,
    pub basic: bool,
    pub bearer: bool,
    /// Kerberos, and NTLM wrapped in what Kerberos uses.
    pub negotiate: bool,
}

impl Offers {
    /// Reads all `WWW-Authenticate` fields of a response. Several offers may share a field.
    pub fn parse<'a>(fields: impl Iterator<Item = &'a str>) -> Self {
        let mut offers = Self::default();
        for item in fields.flat_map(split_list) {
            let (scheme, rest) = item.split_once(char::is_whitespace).unwrap_or((item, ""));
            match scheme.to_ascii_lowercase().as_str() {
                "ntlm" => {
                    let message = rest.trim();
                    offers.ntlm = Some((!message.is_empty()).then(|| message.to_owned()));
                }
                "basic" => offers.basic = true,
                "bearer" => offers.bearer = true,
                "negotiate" | "kerberos" => offers.negotiate = true,
                // A parameter of the offer before it, or something we do not know.
                _ => {}
            }
        }
        offers
    }
}

/// Splits at commas outside quotes.
fn split_list(field: &str) -> impl Iterator<Item = &str> {
    let mut quoted = false;
    let mut escaped = false;
    field
        .split(move |c| {
            let separates = c == ',' && !quoted;
            match c {
                '"' if !escaped => quoted = !quoted,
                _ => {}
            }
            escaped = c == '\\' && !escaped;
            separates
        })
        .map(str::trim)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_separate_and_joined_offers() {
        let separate = Offers::parse(["Negotiate", "NTLM", "Basic realm=\"mail\""].into_iter());
        let joined = ["negotiate, NTLM, Basic realm=\"a, Bearer \\\" b\", charset=\"UTF-8\""];
        assert_eq!(separate, Offers::parse(joined.into_iter()));
        assert_eq!(separate.ntlm, Some(None));
        assert!(separate.basic && separate.negotiate && !separate.bearer);
        let challenge = Offers::parse(["NTLM TlRMTVNTUAACAAAA=="].into_iter());
        assert_eq!(challenge.ntlm, Some(Some("TlRMTVNTUAACAAAA==".into())));
        let modern = "Bearer client_id=\"00000002\", trusted_issuers=\"*\", token_types=\"app\"";
        assert_eq!(
            Offers::parse([modern].into_iter()),
            Offers {
                bearer: true,
                ..Offers::default()
            }
        );
        assert_eq!(Offers::parse([].into_iter()), Offers::default());
    }
}
