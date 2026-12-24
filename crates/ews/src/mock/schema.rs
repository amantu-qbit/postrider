//! What a request has to look like.
//!
//! Exchange checks every request against its schema and refuses one whose elements are in another
//! order, however clear it is what they mean. The table below is written down from the
//! documentation of the operations that a mail client uses. What it does not know is refused too,
//! so that nobody relies on this mock for something it only ignores.

use super::xml::Node;
use std::collections::HashMap;
use std::sync::LazyLock;

/// One type a line. `Name: attributes; children` has elements in it, `Name = a|b` or `Name = kind`
/// has text. A child is `prefix:name`, followed by `=Type` if that is not its own name, and by `?`,
/// `*` or `+` for how often it may come. Of children in parentheses any one may come each time.
/// `!` marks attributes that must be there.
const SCHEMA: &str = "
GetFolder:; m:FolderShape m:FolderIds
FindFolder: Traversal!=Shallow|Deep|SoftDeleted; m:FolderShape m:IndexedPageFolderView=View? m:Restriction? m:ParentFolderIds=FolderIds
CreateFolder:; m:ParentFolderId=Folder1 m:Folders
UpdateFolder:; m:FolderChanges
MoveFolder:; m:ToFolderId=Folder1 m:FolderIds
DeleteFolder: DeleteType!=HardDelete|SoftDelete|MoveToDeletedItems; m:FolderIds
FindItem: Traversal!=Shallow|SoftDeleted|Associated; m:ItemShape m:IndexedPageItemView=View? m:Restriction? m:SortOrder? m:ParentFolderIds=FolderIds m:QueryString?
GetItem:; m:ItemShape m:ItemIds
CreateItem: MessageDisposition=SaveOnly|SendOnly|SendAndSaveCopy SendMeetingInvitations=SendToNone|SendOnlyToAll|SendToAllAndSaveCopy; m:SavedItemFolderId=Folder1? m:Items
UpdateItem: ConflictResolution!=NeverOverwrite|AutoResolve|AlwaysOverwrite MessageDisposition=SaveOnly|SendOnly|SendAndSaveCopy SendMeetingInvitationsOrCancellations=SendToNone|SendOnlyToAll|SendOnlyToChanged|SendToAllAndSaveCopy|SendToChangedAndSaveCopy SuppressReadReceipts=bool; m:SavedItemFolderId=Folder1? m:ItemChanges
DeleteItem: DeleteType!=HardDelete|SoftDelete|MoveToDeletedItems SendMeetingCancellations=SendToNone|SendOnlyToAll|SendToAllAndSaveCopy AffectedTaskOccurrences=AllOccurrences|SpecifiedOccurrenceOnly SuppressReadReceipts=bool; m:ItemIds
MoveItem:; m:ToFolderId=Folder1 m:ItemIds m:ReturnNewItemIds=Bool?
CopyItem:; m:ToFolderId=Folder1 m:ItemIds m:ReturnNewItemIds=Bool?
SyncFolderItems:; m:ItemShape m:SyncFolderId=Folder1 m:SyncState=Text? m:Ignore=ItemIds? m:MaxChangesReturned m:SyncScope?
Subscribe:; m:StreamingSubscriptionRequest
GetStreamingEvents:; m:SubscriptionIds m:ConnectionTimeout
GetAttachment:; m:AttachmentShape? m:AttachmentIds
GetUserConfiguration:; m:UserConfigurationName m:UserConfigurationProperties
GetServiceConfiguration:; m:ActingAs=Mailbox? m:RequestedConfiguration
GetUserOofSettingsRequest:; t:Mailbox=OofMailbox
SetUserOofSettingsRequest:; t:Mailbox=OofMailbox t:UserOofSettings
ResolveNames: ReturnFullContactData!=bool SearchScope=ActiveDirectory|ActiveDirectoryContacts|Contacts|ContactsActiveDirectory ContactDataShape=IdOnly|Default|AllProperties; m:ParentFolderIds=FolderIds? m:UnresolvedEntry=Name

FolderShape:; t:BaseShape t:AdditionalProperties?
ItemShape:; t:BaseShape t:IncludeMimeContent=Bool? t:BodyType? t:UniqueBodyType=BodyType? t:NormalizedBodyType=BodyType? t:FilterHtmlContent=Bool? t:ConvertHtmlCodePageToUTF8=Bool? t:InlineImageUrlTemplate=Text? t:BlockExternalImages=Bool? t:AddBlankTargetToLinks=Bool? t:MaximumBodySize=Int? t:AdditionalProperties?
AttachmentShape:; t:IncludeMimeContent=Bool? t:BodyType? t:FilterHtmlContent=Bool? t:AdditionalProperties?
BaseShape = IdOnly|Default|AllProperties
BodyType = Best|HTML|Text
AdditionalProperties:; (t:FieldURI|t:ExtendedFieldURI)+
FieldURI: FieldURI!=field;
ExtendedFieldURI: PropertyTag=tag PropertyType!=Binary|Boolean|Integer|Long|String|SystemTime DistinguishedPropertySetId=InternetHeaders|Common|PublicStrings PropertySetId=text PropertyName=text PropertyId=int;
View: MaxEntriesReturned=int Offset!=int BasePoint!=Beginning|End;

FolderIds:; (t:FolderId|t:DistinguishedFolderId)+
Folder1:; (t:FolderId|t:DistinguishedFolderId)
FolderId: Id!=text ChangeKey=text;
DistinguishedFolderId: Id!=folder ChangeKey=text; t:Mailbox?
Mailbox:; t:Name=Text? t:EmailAddress=Name? t:RoutingType=Name? t:MailboxType=Name?
OofMailbox:; t:Name=Text? t:Address=Text t:RoutingType=Text?
ItemIds:; t:ItemId+
ItemId: Id!=text ChangeKey=text;

Restriction:; (t:Contains|t:Exists|t:IsEqualTo=Compare|t:IsNotEqualTo=Compare|t:IsGreaterThan=Compare|t:IsGreaterThanOrEqualTo=Compare|t:IsLessThan=Compare|t:IsLessThanOrEqualTo=Compare|t:And=Restriction|t:Not=Restriction|t:Or=Restriction)+
Compare:; (t:FieldURI|t:ExtendedFieldURI) t:FieldURIOrConstant
FieldURIOrConstant:; (t:FieldURI|t:ExtendedFieldURI|t:Constant)
Constant: Value!=text;
Contains: ContainmentMode=FullString|Prefixed|Substring|PrefixOnWords|ExactPhrase ContainmentComparison=Exact|IgnoreCase|IgnoreNonSpacingCharacters|Loose|IgnoreCaseAndNonSpacingCharacters|LooseAndIgnoreCase|LooseAndIgnoreNonSpace|LooseAndIgnoreCaseAndIgnoreNonSpace; (t:FieldURI|t:ExtendedFieldURI) t:Constant
Exists:; (t:FieldURI|t:ExtendedFieldURI)
SortOrder:; t:FieldOrder+
FieldOrder: Order!=Ascending|Descending; (t:FieldURI|t:ExtendedFieldURI)
QueryString = text

Folders:; t:Folder+
Folder:; t:FolderId? t:ParentFolderId=FolderId? t:FolderClass=Text? t:DisplayName=Text? t:TotalCount=Int? t:ChildFolderCount=Int? t:ExtendedProperty* t:UnreadCount=Int?
FolderChanges:; t:FolderChange+
FolderChange:; (t:FolderId|t:DistinguishedFolderId) t:Updates=FolderUpdates
FolderUpdates:; (t:SetFolderField|t:DeleteFolderField=DeleteItemField)+
SetFolderField:; (t:FieldURI|t:ExtendedFieldURI) t:Folder

Items:; (t:Message|t:SuppressReadReceipt)+
SuppressReadReceipt:; t:ReferenceItemId=ItemId
Message:; t:MimeContent? t:ItemId? t:ParentFolderId=FolderId? t:ItemClass=Text? t:Subject=Text? t:DateTimeReceived=Time? t:Size=Int? t:Categories? t:Importance? t:IsSubmitted=Bool? t:IsDraft=Bool? t:DateTimeSent=Time? t:DateTimeCreated=Time? t:HasAttachments=Bool? t:ExtendedProperty* t:Flag? t:InternetMessageId=Text? t:IsRead=Bool?
MimeContent: CharacterSet=text; base64
Importance = Low|Normal|High
Categories:; t:String=Text*
ExtendedProperty:; t:ExtendedFieldURI t:Value=Text
Flag:; t:FlagStatus t:StartDate=Time? t:DueDate=Time? t:CompleteDate=Time?
FlagStatus = NotFlagged|Flagged|Complete
ItemChanges:; t:ItemChange+
ItemChange:; t:ItemId t:Updates=ItemUpdates
ItemUpdates:; (t:SetItemField|t:DeleteItemField)+
SetItemField:; (t:FieldURI|t:ExtendedFieldURI) (t:Message|t:Item=Message)
DeleteItemField:; (t:FieldURI|t:ExtendedFieldURI)

MaxChangesReturned = 1..512
SyncScope = NormalItems|NormalAndAssociatedItems
StreamingSubscriptionRequest: SubscribeToAllFolders=bool; t:FolderIds? t:EventTypes
EventTypes:; t:EventType+
EventType = CopiedEvent|CreatedEvent|DeletedEvent|ModifiedEvent|MovedEvent|NewMailEvent|FreeBusyChangedEvent
SubscriptionIds:; t:SubscriptionId=Name+
ConnectionTimeout = 1..30
AttachmentIds:; t:AttachmentId+
AttachmentId: Id!=text;
UserConfigurationName: Name!=text; (t:FolderId|t:DistinguishedFolderId)
UserConfigurationProperties = Id|Dictionary|XmlData|BinaryData|All
RequestedConfiguration:; m:ConfigurationName+
ConfigurationName = MailTips|UnifiedMessagingConfiguration|ProtectionRules|PolicyNudges
UserOofSettings:; t:OofState t:ExternalAudience t:Duration? t:InternalReply=Reply? t:ExternalReply=Reply?
OofState = Disabled|Enabled|Scheduled
ExternalAudience = None|Known|All
Duration:; t:StartTime=Time t:EndTime=Time
Reply: xml:lang=text; t:Message=Text?
Text = text
Name = name
Bool = bool
Int = int
Time = time
";

const FIELDS: &str = "folder:FolderId folder:ParentFolderId folder:DisplayName folder:UnreadCount \
folder:TotalCount folder:ChildFolderCount folder:FolderClass folder:DistinguishedFolderId item:ItemId \
item:ParentFolderId item:ItemClass item:MimeContent item:Attachments item:Subject item:DateTimeReceived \
item:Size item:Categories item:HasAttachments item:Importance item:InReplyTo item:IsDraft item:IsSubmitted \
item:DateTimeSent item:DateTimeCreated item:Body item:DisplayTo item:DisplayCc item:ConversationId item:Flag \
item:Preview message:InternetMessageId message:IsRead message:IsReadReceiptRequested message:References \
message:ReplyTo message:From message:Sender message:ToRecipients message:CcRecipients message:BccRecipients";

const FOLDERS: &str = "calendar contacts deleteditems drafts inbox journal notes outbox sentitems tasks \
msgfolderroot root junkemail searchfolders syncissues conflicts localfailures serverfailures \
conversationhistory recoverableitemsroot recoverableitemsdeletions clutter";

/// How an element or attribute with text looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Text,
    /// Not empty.
    Name,
    Bool,
    Int,
    Range(i64, i64),
    Time,
    Base64,
    Tag,
    Field,
    Folder,
    OneOf(&'static str),
}

struct Attribute {
    name: &'static str,
    required: bool,
    kind: Kind,
}

/// Children at one place: any of these names with their types, so many times.
struct Particle {
    names: Vec<(&'static str, &'static str)>,
    min: usize,
    max: usize,
}

#[derive(Default)]
struct Type {
    attributes: Vec<Attribute>,
    children: Vec<Particle>,
    text: Option<Kind>,
}

static TYPES: LazyLock<HashMap<&'static str, Type>> = LazyLock::new(|| {
    let lines = SCHEMA.lines().filter(|line| !line.is_empty());
    lines.map(read_type).collect()
});

fn read_type(line: &'static str) -> (&'static str, Type) {
    if let Some((name, kind)) = line.split_once(" = ") {
        return (
            name,
            Type {
                text: Some(read_kind(kind)),
                ..Type::default()
            },
        );
    }
    let (name, rest) = line
        .split_once(": ")
        .or(line.split_once(":"))
        .expect("a type has a name");
    let (attributes, children) = rest.split_once(';').expect("attributes and children");
    let attributes = attributes.split_whitespace().map(|attribute| {
        let (name, kind) = attribute.split_once('=').expect("an attribute has a kind");
        let required = name.ends_with('!');
        Attribute {
            name: name.trim_end_matches('!'),
            required,
            kind: read_kind(kind),
        }
    });
    let attributes = attributes.collect();
    if children.trim() == "base64" {
        return (
            name,
            Type {
                attributes,
                text: Some(Kind::Base64),
                children: Vec::new(),
            },
        );
    }
    let children = children.split_whitespace().map(|child| {
        let (min, max) = match child.chars().last() {
            Some('?') => (0, 1),
            Some('*') => (0, usize::MAX),
            Some('+') => (1, usize::MAX),
            _ => (1, 1),
        };
        let names = child
            .trim_end_matches(['?', '*', '+'])
            .trim_matches(['(', ')']);
        let names = names.split('|').map(|name| {
            let own = || (name, name.split_once(':').map_or(name, |(_, local)| local));
            name.split_once('=').unwrap_or_else(own)
        });
        Particle {
            names: names.collect(),
            min,
            max,
        }
    });
    (
        name,
        Type {
            attributes,
            children: children.collect(),
            text: None,
        },
    )
}

fn read_kind(kind: &'static str) -> Kind {
    match kind {
        "text" => Kind::Text,
        "name" => Kind::Name,
        "bool" => Kind::Bool,
        "int" => Kind::Int,
        "time" => Kind::Time,
        "tag" => Kind::Tag,
        "field" => Kind::Field,
        "folder" => Kind::Folder,
        _ => match kind.split_once("..") {
            Some((from, to)) => Kind::Range(
                from.parse().expect("a number"),
                to.parse().expect("a number"),
            ),
            None => Kind::OneOf(kind),
        },
    }
}

impl Kind {
    fn accepts(self, text: &str) -> bool {
        let one_of = |all: &str, separator: char| all.split(separator).any(|one| one == text);
        let int = |text: &str| text.parse::<i32>().ok().map(i64::from);
        match self {
            Self::Text => true,
            Self::Name => !text.is_empty(),
            Self::Bool => matches!(text, "true" | "false" | "1" | "0"),
            Self::Int => int(text).is_some(),
            Self::Range(from, to) => int(text).is_some_and(|n| (from..=to).contains(&n)),
            Self::Time => super::time::parse(text).is_some(),
            Self::Base64 => text.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'\r' | b'\n')
            }),
            Self::Tag => {
                let digits = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X"));
                digits.is_some_and(|d| {
                    (1..=4).contains(&d.len()) && d.bytes().all(|b| b.is_ascii_hexdigit())
                })
            }
            Self::Field => one_of(FIELDS, ' '),
            Self::Folder => one_of(FOLDERS, ' '),
            Self::OneOf(all) => one_of(all, '|'),
        }
    }
}

/// What is wrong with a request, if anything is.
pub(super) fn check(request: &Node) -> Result<(), String> {
    if request.name != format!("m:{}", request.local()) {
        return Err(format!("the element {} is not known here", request.name));
    }
    check_as(request, request.local())
}

fn check_as(node: &Node, name: &str) -> Result<(), String> {
    let kind = TYPES
        .get(name)
        .ok_or_else(|| format!("the element {} is not known", node.name))?;
    for (key, value) in &node.attributes {
        let known = kind.attributes.iter().find(|a| a.name == key);
        let known =
            known.ok_or_else(|| format!("{} cannot have the attribute {key}", node.name))?;
        if !known.kind.accepts(value) {
            return Err(format!(
                "the attribute {key} of {} cannot be {value:?}",
                node.name
            ));
        }
    }
    let missing = kind
        .attributes
        .iter()
        .find(|a| a.required && node.attribute(a.name).is_none());
    if let Some(attribute) = missing {
        return Err(format!(
            "{} needs the attribute {}",
            node.name, attribute.name
        ));
    }
    match kind.text {
        Some(kind) => {
            if !node.children.is_empty() {
                return Err(format!("{} cannot have elements in it", node.name));
            }
            let text = node.text.as_str();
            // Numbers and dates may have white space around them, names of things may not.
            let text = if matches!(kind, Kind::OneOf(_)) {
                text
            } else {
                text.trim()
            };
            if !kind.accepts(text) {
                let start: String = text.chars().take(40).collect();
                return Err(format!("{} cannot be {start:?}", node.name));
            }
        }
        None if !node.text.trim().is_empty() => {
            return Err(format!("{} cannot have text in it", node.name));
        }
        None => {}
    }
    let mut children = node.children.iter().peekable();
    for particle in &kind.children {
        let mut found = 0;
        while found < particle.max
            && let Some(child) = children.peek()
            && let Some((_, kind)) = particle.names.iter().find(|(name, _)| *name == child.name)
        {
            check_as(child, kind)?;
            children.next();
            found += 1;
        }
        if found < particle.min {
            let expected: Vec<&str> = particle.names.iter().map(|(name, _)| *name).collect();
            let found = children.peek().map_or("the end", |child| &child.name);
            return Err(format!(
                "in {} there is {found} where {} is expected",
                node.name,
                expected.join(" or ")
            ));
        }
    }
    match children.next() {
        Some(child) => Err(format!(
            "in {} the element {} is not expected here",
            node.name, child.name
        )),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every type that the table mentions is in it.
    #[test]
    fn the_table_is_complete() {
        for (name, kind) in TYPES.iter() {
            for (child, of) in kind.children.iter().flat_map(|p| &p.names) {
                assert!(
                    TYPES.contains_key(of),
                    "{name} has {child} of an unknown type {of}"
                );
                assert!(
                    child.starts_with("m:") || child.starts_with("t:"),
                    "{name}: {child}"
                );
            }
        }
        assert_eq!(
            TYPES.len(),
            SCHEMA.lines().filter(|line| !line.is_empty()).count()
        );
    }

    fn verdict(body: &str) -> Result<(), String> {
        let text = format!(
            "<x xmlns:m=\"http://schemas.microsoft.com/exchange/services/2006/messages\" \
             xmlns:t=\"http://schemas.microsoft.com/exchange/services/2006/types\">{body}</x>"
        );
        check(&Node::parse(&text)?.children[0])
    }

    #[test]
    fn order_counts() {
        const SHAPE: &str = "<m:ItemShape><t:BaseShape>IdOnly</t:BaseShape></m:ItemShape>";
        const IDS: &str = "<m:ItemIds><t:ItemId Id=\"a\"/></m:ItemIds>";
        verdict(&format!("<m:GetItem>{SHAPE}{IDS}</m:GetItem>")).unwrap();
        for bad in [
            format!("<m:GetItem>{IDS}{SHAPE}</m:GetItem>"),
            format!("<m:GetItem>{SHAPE}</m:GetItem>"),
            format!("<m:GetItem>{SHAPE}{IDS}{IDS}</m:GetItem>"),
            format!("<m:GetItem a=\"b\">{SHAPE}{IDS}</m:GetItem>"),
            format!("<t:GetItem>{SHAPE}{IDS}</t:GetItem>"),
            format!("<m:GetItem>{SHAPE}<m:ItemIds><m:ItemId Id=\"a\"/></m:ItemIds></m:GetItem>"),
            format!("<m:GetItem>{SHAPE}<m:ItemIds><t:ItemId/></m:ItemIds></m:GetItem>"),
            format!("<m:GetItem>{SHAPE}<m:ItemIds/></m:GetItem>"),
            format!("<m:GetItem>text{SHAPE}{IDS}</m:GetItem>"),
            format!(
                "<m:GetItem>{}{IDS}</m:GetItem>",
                SHAPE.replace("IdOnly", "Everything")
            ),
            "<m:Unknown/>".to_owned(),
        ] {
            assert!(verdict(&bad).is_err(), "{bad}");
        }
    }
}
