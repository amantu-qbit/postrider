//! Signing in through the browser.
//!
//! The engine opens the page of the provider and waits for the browser to come back. What it brings is
//! kept here until an account takes it, and is stored only then. Whoever comes back must be the person
//! who went there, so locking the program ends all sign-ins.
//!
//! A sign-in that ends without an account is forgotten. Only when the user gives it up is the provider told as
//! well. With some services that ends every sign-in of this user with Postrider, so an account that is here
//! already comes first.

use super::servers;
use crate::account::{CALENDAR_GRANT, GRANT, Tokens};
use crate::session::Session;
use pr_discover::{Grant, SignInRequest};
use pr_net::NetContext;
use pr_types::api::{Account, AppEvent, OAuthStartReq, OAuthStartRes};
use pr_types::{AccountConfig, Error, ErrorKind, Result, SignIn};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::runtime::Handle;
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;
use url::Url;

/// To find out where the page is. Most providers are built in, and then nobody has to be asked.
const PREPARING: Duration = Duration::from_secs(30);
/// To open the browser. If it takes longer the user has the address anyway.
const OPENING: Duration = Duration::from_secs(5);
/// How long a finished sign-in waits for its account. Long enough to correct a setting and try again.
const KEPT: Duration = Duration::from_secs(10 * 60);
/// To give the access back. If that fails it stays valid, but nobody has it any more.
const REVOKING: Duration = Duration::from_secs(15);
/// Each has a port open on this computer. Nobody signs in to more accounts at the same time.
const MAX_FLOWS: usize = 8;

/// The sign-ins that are waiting for the browser or for their account.
#[derive(Default)]
pub(super) struct Flows(Mutex<Vec<Flow>>);

struct Flow {
    id: String,
    email: String,
    /// Ends the task that takes care of it.
    end: CancellationToken,
    /// Once the user has signed in.
    done: Option<Arc<Tokens>>,
    /// An account is being set up with it.
    taken: bool,
    /// Given up while that was going on. If nothing comes of the account, the access is given back.
    given_up: bool,
}

impl Flows {
    fn change<R>(&self, f: impl FnOnce(&mut Vec<Flow>) -> R) -> R {
        f(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// A user who starts again has given up the attempt before.
    fn add(&self, new: Flow) {
        self.change(|all| {
            while all.len() >= MAX_FLOWS {
                all.remove(0).end.cancel();
            }
            all.iter()
                .filter(|f| servers::same_address(&f.email, &new.email))
                .for_each(|f| f.end.cancel());
            all.retain(|f| !f.end.is_cancelled());
            all.push(new);
        });
    }

    /// The user has signed in. `false` if nobody is interested any more.
    fn signed_in(&self, id: &str, tokens: Tokens) -> bool {
        self.change(|all| {
            let flow = all.iter_mut().find(|f| f.id == id);
            flow.map(|f| f.done = Some(Arc::new(tokens))).is_some()
        })
    }

    /// Nobody waits for it any more. `None` if it was not there.
    fn end(&self, id: &str) -> Option<Flow> {
        self.change(|all| {
            let flow = all.remove(all.iter().position(|f| f.id == id)?);
            flow.end.cancel();
            Some(flow)
        })
    }

    /// The user does not want it. The answer is the sign-in that has to be given back now.
    fn give_up(&self, id: &str) -> Option<Flow> {
        self.change(|all| {
            let at = all.iter().position(|f| f.id == id)?;
            all[at].end.cancel();
            if all[at].taken {
                all[at].given_up = true;
                return None;
            }
            Some(all.remove(at))
        })
    }

    /// The account it was taken for has not been saved. The answer is as above.
    fn put_back(&self, id: &str) -> Option<Flow> {
        self.change(|all| {
            let at = all.iter().position(|f| f.id == id)?;
            all[at].taken = false;
            all[at].given_up.then(|| all.remove(at))
        })
    }

    /// The answer is the ones for which the interface is still waiting.
    pub fn end_all(&self) -> Vec<String> {
        self.change(|all| {
            all.iter().for_each(|f| f.end.cancel());
            all.drain(..)
                .filter(|f| f.done.is_none())
                .map(|f| f.id)
                .collect()
        })
    }

    fn take(&self, id: &str, email: &str) -> Result<Arc<Tokens>> {
        let gone = || Error::not_found("This sign-in is no longer valid. Sign in again");
        self.change(|all| {
            let is_it =
                |f: &&mut Flow| f.id == id && !f.given_up && servers::same_address(&f.email, email);
            let flow = all.iter_mut().find(is_it).ok_or_else(gone)?;
            let tokens = flow
                .done
                .clone()
                .ok_or_else(|| Error::conflict("Finish signing in in the browser first"))?;
            if std::mem::replace(&mut flow.taken, true) {
                return Err(Error::conflict("This sign-in is being used already"));
            }
            Ok(tokens)
        })
    }
}

/// The tokens of a finished sign-in, for one account and only once. They can be taken again if the account
/// could not be saved.
pub(crate) async fn take(
    s: &Arc<Session>,
    id: &str,
    email: &str,
    config: &AccountConfig,
) -> Result<Taken> {
    let tokens = s.setup.flows.take(id, email)?;
    let taken = Taken {
        session: s.clone(),
        id: id.to_owned(),
        tokens,
    };
    taken.tokens.check(config).await?;
    Ok(taken)
}

/// A finished sign-in that nobody else can take.
pub(crate) struct Taken {
    session: Arc<Session>,
    id: String,
    pub tokens: Arc<Tokens>,
}

impl Taken {
    /// They belong to an account now.
    pub fn used(self) {
        self.session.setup.flows.end(&self.id);
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        // Without a runtime the program is ending.
        if let Some(flow) = self.session.setup.flows.put_back(&self.id)
            && Handle::try_current().is_ok()
        {
            self.session
                .tasks
                .spawn(give_back(self.session.clone(), flow));
        }
    }
}

/// `accounts.oauth_cancel`
pub(super) fn cancel(s: &Arc<Session>, id: &str) {
    if let Some(flow) = s.setup.flows.give_up(id) {
        s.tasks.spawn(give_back(s.clone(), flow));
    }
}

/// Take back what the user has allowed, unless an account here lives on the same permission.
async fn give_back(s: Arc<Session>, flow: Flow) {
    let Some(grant) = flow.done.as_ref().and_then(|tokens| tokens.grant()) else {
        return;
    };
    let sign_in = SignIn::Oauth {
        provider: grant.provider().clone(),
    };
    let is_needed = match s.store.accounts().await {
        Ok(all) => all
            .iter()
            .any(|a| a.config.sign_in == sign_in && servers::same_address(&a.email, &flow.email)),
        Err(_) => true,
    };
    if !is_needed {
        revoke(s, grant).await;
    }
}

/// Tell the provider that nobody will use this sign-in any more. Nobody waits for this.
pub(super) async fn revoke(s: Arc<Session>, grant: Grant) {
    match timeout(REVOKING, pr_discover::revoke(&s.net(), &grant)).await {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => tracing::warn!(kind = ?error.kind, "a sign-in could not be given back"),
        Err(_) => tracing::warn!("a sign-in could not be given back in time"),
    }
}

/// `accounts.oauth_start`
pub(super) async fn start(s: &Arc<Session>, req: OAuthStartReq) -> Result<OAuthStartRes> {
    let email = servers::address(&req.email)?;
    let config = servers::check(req.config)?;
    if !matches!(config.sign_in, SignIn::Oauth { .. }) {
        return Err(Error::invalid(
            "This account signs in with a password, not in the browser",
        ));
    }
    // The page has named all of these, so whoever goes on agrees to them.
    let confirmed = pr_discover::hosts(&config);
    let mut aliases = Vec::new();
    for account in s.store.accounts().await? {
        if servers::same_address(&account.email, &email) {
            aliases.extend(account.identities.into_iter().map(|i| i.email));
        }
    }
    let clients = super::clients(s);
    let request = SignInRequest {
        email: &email,
        config: &config,
        aliases: &aliases,
        confirmed: &confirmed,
        clients: &clients,
    };
    let net = s.net();
    let page = timeout(s.pace(PREPARING), pr_discover::start(&net, &request));
    let page = page.await.unwrap_or_else(|_| Err(late()))?;
    wait(s, page, net, email, config, GRANT).await
}

/// `calendars.oauth_start`: the same for access to the calendars of an account and nothing else. `config`
/// is that of the calendars.
pub(crate) async fn start_for_calendars(
    s: &Arc<Session>,
    account: &Account,
    config: AccountConfig,
) -> Result<OAuthStartRes> {
    let aliases: Vec<_> = account.identities.iter().map(|i| i.email.clone()).collect();
    let clients = super::clients(s);
    let request = SignInRequest {
        email: &account.email,
        config: &config,
        aliases: &aliases,
        confirmed: &[],
        clients: &clients,
    };
    let net = s.net();
    let page = timeout(
        s.pace(PREPARING),
        pr_discover::start_for_calendars(&net, &request),
    );
    let page = page.await.unwrap_or_else(|_| Err(late()))?;
    wait(s, page, net, account.email.clone(), config, CALENDAR_GRANT).await
}

fn late() -> Error {
    Error::timeout("The sign-in service did not answer in time")
}

/// Open the browser, and wait for it in the background. `name` is where the store will have the result.
async fn wait(
    s: &Arc<Session>,
    page: pr_discover::Flow,
    net: NetContext,
    email: String,
    config: AccountConfig,
    name: &'static str,
) -> Result<OAuthStartRes> {
    let (id, end) = (new_id(), CancellationToken::new());
    let address = page.auth_url().to_owned();
    s.setup.flows.add(Flow {
        id: id.clone(),
        email,
        end: end.clone(),
        done: None,
        taken: false,
        given_up: false,
    });
    if s.is_shut() || s.tasks.stopping() {
        s.setup.flows.end_all();
        return Err(Error::locked("Postrider is locked"));
    }
    s.tasks.spawn({
        let (s, id) = (s.clone(), id.clone());
        async move {
            let signing_in = async {
                let signed_in = page.finish().await?;
                Tokens::entered(&s, net, &config, signed_in, name)
            };
            let Some(result) = end.run_until_cancelled(signing_in).await else {
                return;
            };
            let flows = &s.setup.flows;
            let (is_wanted, error) = match result {
                Ok(tokens) => (flows.signed_in(&id, tokens), None),
                Err(e) => (flows.end(&id).is_some(), Some(e)),
            };
            if !is_wanted {
                return;
            }
            let (is_kept, kind) = (error.is_none(), error.as_ref().map(|e| e.kind));
            s.send(AppEvent::Oauth {
                flow: id.clone(),
                error: error.map(Into::into),
            });
            if kind != Some(ErrorKind::Timeout) {
                // The user is looking at the browser. Not if nothing came from there for ten minutes.
                s.send(AppEvent::Focus);
            }
            if is_kept && end.run_until_cancelled(sleep(s.pace(KEPT))).await.is_some() {
                flows.end(&id);
            }
        }
    });
    open(s, &address).await;
    Ok(OAuthStartRes {
        flow: id,
        auth_url: address,
    })
}

async fn open(s: &Session, address: &str) {
    if !Url::parse(address).is_ok_and(|u| u.scheme() == "https") {
        return;
    }
    match timeout(OPENING, s.host.open_url(address)).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::warn!(kind = ?error.kind, "the browser could not be opened"),
        Err(_) => tracing::warn!("the browser takes long to open"),
    }
}

/// Nobody can guess it.
fn new_id() -> String {
    format!("{:032x}", rand::random::<u128>())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flow(id: &str, email: &str) -> (Flow, CancellationToken) {
        let end = CancellationToken::new();
        let (id, email) = (id.into(), email.into());
        (
            Flow {
                id,
                email,
                end: end.clone(),
                done: None,
                taken: false,
                given_up: false,
            },
            end,
        )
    }

    /// Finished sign-ins need a provider; see `crates/engine/tests`.
    #[test]
    fn a_new_attempt_ends_the_one_before_for_the_same_address() {
        let flows = Flows::default();
        let (a, a_ended) = flow("1", "anna@example.org");
        let (b, b_ended) = flow("2", "ben@example.org");
        flows.add(a);
        flows.add(b);
        flows.add(flow("3", "Anna@EXAMPLE.org").0);
        assert!(a_ended.is_cancelled() && !b_ended.is_cancelled());
        assert!(flows.end("1").is_none(), "it is gone");
        assert!(flows.end("2").is_some() && b_ended.is_cancelled());
        assert_eq!(flows.end_all(), ["3"]);
        assert_eq!(flows.end_all(), [""; 0]);
    }

    #[test]
    fn there_are_never_many_at_once() {
        let flows = Flows::default();
        let (first, ended) = flow("first", "first@example.org");
        flows.add(first);
        for n in 1..MAX_FLOWS {
            flows.add(flow(&n.to_string(), &format!("{n}@example.org")).0);
        }
        assert!(!ended.is_cancelled());
        flows.add(flow("one more", "more@example.org").0);
        assert!(ended.is_cancelled());
        assert_eq!(flows.end_all().len(), MAX_FLOWS);
    }

    #[test]
    fn a_sign_in_that_is_given_up_while_it_is_used_comes_back_only_to_end() {
        let flows = Flows::default();
        let (mut one, ended) = flow("1", "anna@example.org");
        one.taken = true;
        flows.add(one);
        assert!(
            flows.give_up("1").is_none(),
            "the account may still be saved with it"
        );
        assert!(ended.is_cancelled());
        assert_eq!(
            flows.take("1", "anna@example.org").err().map(|e| e.kind),
            Some(ErrorKind::NotFound)
        );
        assert!(flows.put_back("1").is_some());
        assert!(flows.put_back("1").is_none() && flows.give_up("1").is_none());

        let (mut two, _) = flow("2", "anna@example.org");
        two.taken = true;
        flows.add(two);
        assert!(
            flows.put_back("2").is_none(),
            "it waits for the next attempt"
        );
        assert!(flows.give_up("2").is_some());
    }

    #[test]
    fn nobody_can_guess_the_name_of_a_sign_in() {
        let (a, b) = (new_id(), new_id());
        assert!(a.len() == 32 && a != b);
    }
}
