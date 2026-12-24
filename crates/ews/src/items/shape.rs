//! Which properties to ask for.

use crate::xml::escape;
use std::fmt::Write;

/// Only which items there are.
pub(crate) const BARE: &str = "<m:ItemShape><t:BaseShape>IdOnly</t:BaseShape></m:ItemShape>";

/// Where items are in time, whether they are mail, and what can be told without looking inside.
pub(crate) const LISTING: &str = "<m:ItemShape><t:BaseShape>IdOnly</t:BaseShape><t:AdditionalProperties>\
    <t:FieldURI FieldURI=\"item:ItemClass\"/>\
    <t:FieldURI FieldURI=\"item:DateTimeReceived\"/>\
    <t:FieldURI FieldURI=\"item:Categories\"/>\
    <t:FieldURI FieldURI=\"item:IsDraft\"/>\
    <t:FieldURI FieldURI=\"item:Flag\"/>\
    <t:FieldURI FieldURI=\"message:IsRead\"/>\
    <t:ExtendedFieldURI PropertyTag=\"0x1081\" PropertyType=\"Integer\"/>\
    </t:AdditionalProperties></m:ItemShape>";

/// Everything that a list of messages shows, and the structure of the message.
pub(crate) const FULL: &str = "<m:ItemShape><t:BaseShape>IdOnly</t:BaseShape><t:AdditionalProperties>\
    <t:FieldURI FieldURI=\"item:ParentFolderId\"/>\
    <t:FieldURI FieldURI=\"item:ItemClass\"/>\
    <t:FieldURI FieldURI=\"item:Subject\"/>\
    <t:FieldURI FieldURI=\"item:Attachments\"/>\
    <t:FieldURI FieldURI=\"item:HasAttachments\"/>\
    <t:FieldURI FieldURI=\"item:DateTimeReceived\"/>\
    <t:FieldURI FieldURI=\"item:DateTimeCreated\"/>\
    <t:FieldURI FieldURI=\"item:DateTimeSent\"/>\
    <t:FieldURI FieldURI=\"item:Size\"/>\
    <t:FieldURI FieldURI=\"item:Categories\"/>\
    <t:FieldURI FieldURI=\"item:Importance\"/>\
    <t:FieldURI FieldURI=\"item:InReplyTo\"/>\
    <t:FieldURI FieldURI=\"item:IsDraft\"/>\
    <t:FieldURI FieldURI=\"item:ConversationId\"/>\
    <t:FieldURI FieldURI=\"item:Flag\"/>\
    <t:FieldURI FieldURI=\"item:Preview\"/>\
    <t:FieldURI FieldURI=\"message:Sender\"/>\
    <t:FieldURI FieldURI=\"message:ToRecipients\"/>\
    <t:FieldURI FieldURI=\"message:CcRecipients\"/>\
    <t:FieldURI FieldURI=\"message:BccRecipients\"/>\
    <t:FieldURI FieldURI=\"message:From\"/>\
    <t:FieldURI FieldURI=\"message:InternetMessageId\"/>\
    <t:FieldURI FieldURI=\"message:IsRead\"/>\
    <t:FieldURI FieldURI=\"message:References\"/>\
    <t:FieldURI FieldURI=\"message:ReplyTo\"/>\
    <t:ExtendedFieldURI PropertyTag=\"0x007D\" PropertyType=\"String\"/>\
    <t:ExtendedFieldURI PropertyTag=\"0x1016\" PropertyType=\"Integer\"/>\
    <t:ExtendedFieldURI PropertyTag=\"0x1081\" PropertyType=\"Integer\"/>\
    <t:ExtendedFieldURI PropertyTag=\"0x300B\" PropertyType=\"Binary\"/>\
    </t:AdditionalProperties></m:ItemShape>";

/// What every item has, for the few on which the server chokes when asked for [`FULL`].
pub(crate) const MINIMAL: &str = "<m:ItemShape><t:BaseShape>IdOnly</t:BaseShape><t:AdditionalProperties>\
    <t:FieldURI FieldURI=\"item:ParentFolderId\"/>\
    <t:FieldURI FieldURI=\"item:ItemClass\"/>\
    <t:FieldURI FieldURI=\"item:Subject\"/>\
    <t:FieldURI FieldURI=\"item:DateTimeReceived\"/>\
    <t:FieldURI FieldURI=\"item:DateTimeCreated\"/>\
    <t:FieldURI FieldURI=\"item:DateTimeSent\"/>\
    <t:FieldURI FieldURI=\"item:Size\"/>\
    <t:FieldURI FieldURI=\"item:Categories\"/>\
    <t:ExtendedFieldURI PropertyTag=\"0x300B\" PropertyType=\"Binary\"/>\
    </t:AdditionalProperties></m:ItemShape>";

/// `<m:ItemIds>` with these.
pub(crate) fn item_ids<'a>(ids: impl IntoIterator<Item = &'a str>) -> String {
    let mut list = String::from("<m:ItemIds>");
    for id in ids {
        let _ = write!(list, "<t:ItemId Id=\"{}\"/>", escape(id));
    }
    list + "</m:ItemIds>"
}
