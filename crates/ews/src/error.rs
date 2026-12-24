//! Exchange's response codes in our terms.
//!
//! There are about 400 of them. Listed here are those that a mail client can meet; the others are
//! reported as "the server refused" with the code in the detail. The code never goes into the
//! message, as it comes from the server like the text behind it.

use crate::xml::Element;
use pr_types::{Error, ErrorKind};
use std::time::Duration;

/// Longest detail kept.
const MAX_DETAIL: usize = 500;
/// The longest pause Exchange asks for in practice is five minutes.
const MAX_BACK_OFF: Duration = Duration::from_secs(3600);

/// What the server says about a request, or a part of it, that did not succeed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Refusal {
    pub code: String,
    text: String,
    back_off: Option<Duration>,
}

impl Refusal {
    /// Reads the code, the text and the additional values, which are at the same place in a
    /// response message and in the `detail` of a fault.
    pub fn read(element: Element<'_>, fallback: &str) -> Self {
        let mut refusal = Self {
            code: element
                .child_text("ResponseCode")
                .unwrap_or_default()
                .trim()
                .to_owned(),
            text: ["MessageText", "Message"]
                .iter()
                .find_map(|name| element.child_text(name))
                .unwrap_or(fallback)
                .to_owned(),
            back_off: None,
        };
        let values = element
            .child("MessageXml")
            .into_iter()
            .flat_map(|xml| xml.children());
        for value in values.filter(|v| v.name() == "Value") {
            match value.attribute("Name") {
                Some("BackOffMilliseconds") => {
                    let wait = value.text().trim().parse().ok().map(Duration::from_millis);
                    refusal.back_off = wait.map(|wait| wait.min(MAX_BACK_OFF));
                }
                // Says more than the "internal server error" around it.
                Some("InnerErrorResponseCode") if refusal.code == "ErrorInternalServerError" => {
                    refusal.code = value.text().trim().to_owned();
                }
                _ => {}
            }
        }
        refusal
    }

    /// The item, folder or attachment is not there.
    pub fn is_missing(&self) -> bool {
        self.kind().0 == ErrorKind::NotFound
    }

    /// The item is not there. A folder that is missing says nothing about the items.
    pub fn is_missing_item(&self) -> bool {
        self.is_missing() && !self.code.contains("Folder")
    }

    /// Somebody else has changed the item, or the server wants to know which version is meant.
    pub fn is_conflict(&self) -> bool {
        matches!(
            self.code.as_str(),
            "ErrorIrresolvableConflict"
                | "ErrorStaleObject"
                | "ErrorChangeKeyRequired"
                | "ErrorChangeKeyRequiredForWriteOperations"
                | "ErrorInvalidChangeKey"
        )
    }

    /// The server does not know the version of the protocol that we ask for.
    pub fn is_about_version(&self) -> bool {
        matches!(
            self.code.as_str(),
            "ErrorInvalidServerVersion"
                | "ErrorIncorrectSchemaVersion"
                | "ErrorInvalidSchemaVersionForMailboxVersion"
                | "ErrorSchemaValidation"
                | "ErrorInvalidRequest"
        )
    }

    fn kind(&self) -> (ErrorKind, &'static str) {
        use ErrorKind as K;
        match self.code.as_str() {
            "ErrorServerBusy"
            | "ErrorTooManyObjectsOpened"
            | "ErrorExceededConnectionCount"
            | "ErrorExceededSubscriptionCount"
            | "ErrorExceededFindCountLimit"
            | "ErrorBatchProcessingStopped" => (K::RateLimited, "The server asks to slow down"),

            "ErrorInternalServerTransientError"
            | "ErrorMailboxStoreUnavailable"
            | "ErrorMailboxMoveInProgress"
            | "ErrorMailboxFailover"
            | "ErrorConnectionFailed"
            | "ErrorNoRespondingCASInDestinationSite"
            | "ErrorProxyRequestProcessingFailed"
            | "ErrorProxiedSubscriptionCallFailure"
            | "ErrorProxyCallFailed"
            | "ErrorProxyTokenExpired"
            | "ErrorADOperation"
            | "ErrorADUnavailable"
            | "ErrorNotEnoughMemory"
            | "ErrorInsufficientResources"
            | "ErrorInternalServerError" => {
                (K::Network, "The server has a problem and could not do this")
            }
            "ErrorTimeoutExpired" | "ErrorRequestAborted" => {
                (K::Timeout, "The server took too long")
            }

            "ErrorItemNotFound"
            | "ErrorFolderNotFound"
            | "ErrorParentFolderNotFound"
            | "ErrorToFolderNotFound"
            | "ErrorSyncFolderNotFound"
            | "ErrorSavedItemFolderNotFound"
            // Identifiers of another mailbox or server name nothing here.
            | "ErrorInvalidId"
            | "ErrorInvalidIdEmpty"
            | "ErrorInvalidIdMalformed"
            | "ErrorInvalidIdMalformedEwsLegacyIdFormat"
            | "ErrorInvalidIdMonikerTooLong"
            | "ErrorInvalidIdNotAnItemAttachmentId"
            | "ErrorInvalidIdStoreObjectIdTooLong"
            | "ErrorInvalidIdTooManyAttachmentLevels"
            | "ErrorInvalidIdXml"
            | "ErrorInvalidFolderId"
            | "ErrorInvalidAttachmentId" => (K::NotFound, "This does not exist on the server any more"),

            "ErrorInvalidSyncStateData" => {
                (K::StateExpired, "The server no longer knows where the synchronisation stopped")
            }

            "ErrorIrresolvableConflict"
            | "ErrorStaleObject"
            | "ErrorChangeKeyRequired"
            | "ErrorChangeKeyRequiredForWriteOperations"
            | "ErrorInvalidChangeKey"
            | "ErrorFolderSavePropertyError"
            | "ErrorItemSavePropertyError" => (K::Conflict, "It was changed elsewhere in the meantime"),
            "ErrorFolderExists" => (K::Conflict, "A folder with this name already exists"),

            "ErrorQuotaExceeded" => (K::Quota, "The mailbox is full"),
            "ErrorMessageSizeExceeded" | "ErrorAttachmentSizeLimitExceeded" => {
                (K::Quota, "The message is larger than the server accepts")
            }
            "ErrorDataSizeLimitExceeded" | "ErrorRequestStreamTooBig" => {
                (K::Quota, "This is larger than the server accepts")
            }
            "ErrorSubmissionQuotaExceeded"
            | "ErrorExceededMaxRecipientLimit"
            | "ErrorExceededMessageLimit" => {
                (K::Quota, "The server's limit for sending is reached")
            }

            "ErrorMessageBlocked" | "ErrorMessageSubmissionBlocked" => {
                (K::Permission, "The server does not let this account send")
            }
            "ErrorVirusDetected" | "ErrorVirusMessageDeleted" => {
                (K::Permission, "The server says there is malware in this")
            }
            "ErrorSendAsDenied" => (K::Permission, "This account may not send from this address"),
            "ErrorNonExistentMailbox"
            | "ErrorMissingEmailAddress"
            | "ErrorMailboxLogonFailed"
            | "ErrorInvalidLicense"
            | "ErrorUserNotAllowedByPolicy" => {
                (K::Permission, "This account has no mailbox that can be opened")
            }
            "ErrorAccountDisabled" => (K::Permission, "The account is disabled"),
            "ErrorPasswordExpired" | "ErrorPasswordChangeRequired" => {
                (K::Auth, "The password has expired and must be changed")
            }
            "ErrorAccessDenied"
            | "ErrorAccessModeSpecified"
            | "ErrorCannotDeleteObject"
            | "ErrorCannotEmptyFolder"
            | "ErrorCannotOpenFileAttachment"
            | "ErrorCreateItemAccessDenied"
            | "ErrorCreateSubfolderAccessDenied"
            | "ErrorDeleteDistinguishedFolder"
            | "ErrorDistinguishedUserNotSupported"
            | "ErrorManagedFolderNotFound"
            | "ErrorMoveDistinguishedFolder"
            | "ErrorPermissionNotAllowedByPolicy"
            | "ErrorProxyRequestNotAllowed"
            | "ErrorSendMeetingInvitationsRequired" => (K::Permission, "The server does not allow this"),

            "ErrorInvalidRecipients"
            | "ErrorInvalidSmtpAddress"
            | "ErrorMissingRecipients"
            | "ErrorMailRecipientNotFound" => {
                (K::Invalid, "The server does not accept one of the recipients")
            }
            "ErrorMimeContentInvalid"
            | "ErrorMimeContentInvalidBase64String"
            | "ErrorMimeContentConversionFailed"
            | "ErrorContentConversionFailed"
            | "ErrorUnsupportedMimeConversion" => {
                (K::Invalid, "The server could not read the message")
            }
            "ErrorQueryFilterTooLong"
            | "ErrorRestrictionTooComplex"
            | "ErrorRestrictionTooLong"
            | "ErrorSearchQueryHasTooManyKeywords" => (K::Invalid, "This search is too complex"),
            "ErrorInvalidScheduledOofDuration" | "ErrorInvalidUserOofSettings" => {
                (K::Invalid, "The server does not accept these times for automatic replies")
            }

            "ErrorInvalidServerVersion"
            | "ErrorIncorrectSchemaVersion"
            | "ErrorInvalidSchemaVersionForMailboxVersion" => (
                K::Unsupported,
                "The server is older than Exchange 2013, which is not supported",
            ),
            "ErrorInvalidOperation"
            | "ErrorContentIndexingNotEnabled"
            | "ErrorUnsupportedPathForQuery"
            | "ErrorUnsupportedPathForSortGroup"
            | "ErrorUnsupportedPropertyDefinition"
            | "ErrorUnsupportedQueryFilter"
            | "ErrorUnsupportedRecurrence"
            | "ErrorUnsupportedSubFilter"
            | "ErrorUnsupportedTypeForConversion"
            | "ErrorInvalidSubscriptionRequest" => (K::Unsupported, "The server does not support this"),

            _ => (K::Protocol, "The server refused the request"),
        }
    }

    /// The error to report.
    pub fn error(&self) -> Error {
        let (kind, message) = self.kind();
        let mut detail = format!("{}: {}", self.code, self.text.trim());
        if detail.len() > MAX_DETAIL {
            detail.truncate(detail.floor_char_boundary(MAX_DETAIL));
        }
        let error = Error::new(kind, message).with_detail(detail);
        match self.back_off {
            Some(wait) if kind == ErrorKind::RateLimited => error.with_retry_after(wait),
            // Whatever it is, the server wants to be left alone.
            Some(wait) if error.is_transient() => Error::rate_limited(message)
                .with_detail(&self.code)
                .with_retry_after(wait),
            _ => error,
        }
    }
}
