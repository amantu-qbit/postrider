//! The Secret Service: GNOME Keyring, KWallet, KeePassXC and others behind one D-Bus interface.
//!
//! Every use has a connection of its own that is closed afterwards, and with it the session in which
//! the key travels encrypted.

use super::{LABEL, NAME};
use pr_types::{Error, ErrorKind, Result};
use secret_service::{Collection, EncryptionType, SecretService};
use std::collections::HashMap;
use std::future::Future;
use std::pin::pin;
use std::time::Duration;
use zbus::Connection;
use zbus::fdo::DBusProxy;
use zbus::names::{BusName, OwnedUniqueName};
use zeroize::Zeroizing;

const SERVICE: &str = "org.freedesktop.secrets";
/// At login many programs start at once, and this may be the one that starts the service.
const START: Duration = Duration::from_secs(20);
const ANSWER: Duration = Duration::from_secs(10);

/// `Unsupported` if this desktop has no keychain, not even one that could be started.
pub async fn check() -> Result<()> {
    let bus = limited(ANSWER, Connection::session())
        .await?
        .map_err(|_| none())?;
    exists(&bus).await
}

pub async fn read(id: &str) -> Result<Option<Zeroizing<Vec<u8>>>> {
    let service = Service::open().await?;
    let found = limited(ANSWER, service.secrets.search_items(attributes(id)))
        .await?
        .map_err(failed)?;
    if let Some(item) = found.unlocked.first() {
        return limited(ANSWER, item.get_secret())
            .await?
            .map(|s| Some(Zeroizing::new(s)))
            .map_err(failed);
    }
    let Some(item) = found.locked.first() else {
        return Ok(None);
    };
    service.patiently(item.unlock()).await?;
    limited(ANSWER, item.get_secret())
        .await?
        .map(|s| Some(Zeroizing::new(s)))
        .map_err(failed)
}

pub async fn write(id: &str, text: &str) -> Result<()> {
    let service = Service::open().await?;
    let collection = service.default_collection().await?;
    if limited(ANSWER, collection.is_locked())
        .await?
        .map_err(failed)?
    {
        service.patiently(collection.unlock()).await?;
    }
    service
        .patiently(collection.create_item(
            LABEL,
            attributes(id),
            text.as_bytes(),
            true,
            "text/plain",
        ))
        .await?;
    Ok(())
}

pub async fn delete(id: &str) -> Result<()> {
    let service = Service::open().await?;
    let found = limited(ANSWER, service.secrets.search_items(attributes(id)))
        .await?
        .map_err(failed)?;
    for item in &found.locked {
        service.patiently(item.unlock()).await?;
    }
    for item in found.unlocked.iter().chain(&found.locked) {
        service.patiently(item.delete()).await?;
    }
    Ok(())
}

fn attributes(id: &str) -> HashMap<&str, &str> {
    HashMap::from([("application", "org.postrider.Postrider"), ("folder", id)])
}

struct Service {
    bus: Connection,
    /// The program behind the service. If it dies, another one may take the name, which knows nothing
    /// of what the user is being asked.
    owner: OwnedUniqueName,
    secrets: SecretService<'static>,
}

impl Service {
    async fn open() -> Result<Self> {
        let bus = limited(ANSWER, Connection::session())
            .await?
            .map_err(|_| none())?;
        exists(&bus).await?;
        let connected = SecretService::connect_with_existing(EncryptionType::Dh, bus.clone());
        let secrets = limited(START, connected).await?.map_err(failed)?;
        let owner = async {
            DBusProxy::new(&bus)
                .await?
                .get_name_owner(BusName::try_from(SERVICE)?)
                .await
                .map_err(zbus::Error::from)
        };
        let owner = limited(ANSWER, owner)
            .await?
            .map_err(|e| failed(e.into()))?;
        Ok(Self {
            bus,
            owner,
            secrets,
        })
    }

    /// The one that is unlocked at login. Never the one called `session`, which is forgotten at
    /// logout: the key has to last as long as the mail.
    async fn default_collection(&self) -> Result<Collection<'_>> {
        match limited(ANSWER, self.secrets.get_default_collection()).await? {
            Ok(c) => Ok(c),
            Err(secret_service::Error::NoResult) => {
                self.patiently(self.secrets.create_collection("Default", "default"))
                    .await
            }
            Err(e) => Err(failed(e)),
        }
    }

    /// For everything that may ask the user, who can take an hour. As long as the service answers in
    /// between, it is waited for.
    async fn patiently<T>(
        &self,
        work: impl Future<Output = std::result::Result<T, secret_service::Error>>,
    ) -> Result<T> {
        let mut work = pin!(work);
        loop {
            tokio::select! {
                done = &mut work => return done.map_err(failed),
                () = tokio::time::sleep(ANSWER) => {
                    let owner = BusName::from(self.owner.clone());
                    let ping = self.bus.call_method(Some(owner), "/", Some("org.freedesktop.DBus.Peer"), "Ping", &());
                    limited(ANSWER, ping).await?.map_err(|e| failed(e.into()))?;
                }
            }
        }
    }
}

async fn exists(bus: &Connection) -> Result<()> {
    let ask = async {
        let names = DBusProxy::new(bus).await?;
        if names.name_has_owner(BusName::try_from(SERVICE)?).await? {
            return Ok(true);
        }
        Ok(names
            .list_activatable_names()
            .await?
            .iter()
            .any(|n| n.as_str() == SERVICE))
    };
    match limited(ANSWER, ask).await? {
        Ok(true) => Ok(()),
        Ok(false) => Err(none()),
        Err(e) => Err(failed(zbus::Error::into(e))),
    }
}

async fn limited<T>(time: Duration, work: impl Future<Output = T>) -> Result<T> {
    let timeout = |_| Error::new(ErrorKind::Timeout, "The keychain does not answer");
    tokio::time::timeout(time, work).await.map_err(timeout)
}

fn none() -> Error {
    Error::unsupported(format!(
        "This desktop has no keychain that {NAME} could use"
    ))
}

fn failed(e: secret_service::Error) -> Error {
    use secret_service::Error as E;
    match e {
        E::Prompt | E::Locked => Error::new(ErrorKind::Locked, "The keychain was not unlocked"),
        E::Unavailable => none(),
        e => Error::new(ErrorKind::Internal, "The keychain cannot be used")
            .with_detail(e.to_string()),
    }
}
