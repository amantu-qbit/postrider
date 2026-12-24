//! The methods of the interface. Each is one line: nobody gets past `session()` while the interface is
//! locked, and what it does is in the module it names.

use crate::{
    Engine, accounts, actions, calendar, keys, lists, mailboxes, outbox, people, reading, rules,
    search, setup, writing,
};
use async_trait::async_trait;
use pr_types::api::*;
use pr_types::*;

#[async_trait]
impl Api for Engine {
    async fn app_bootstrap(&self, _: Empty) -> ApiResult<Bootstrap> {
        Ok(self.0.bootstrap().await?)
    }
    async fn app_unlock(&self, req: UnlockReq) -> ApiResult<Bootstrap> {
        Ok(self.0.unlock(req).await?)
    }
    async fn app_lock(&self, _: Empty) -> ApiResult<Empty> {
        self.0.lock().await?;
        Ok(Empty {})
    }
    async fn app_set_passphrase(&self, req: SetPassphraseReq) -> ApiResult<Empty> {
        self.0.set_passphrase(req).await?;
        Ok(Empty {})
    }
    async fn app_reset(&self, _: Empty) -> ApiResult<Bootstrap> {
        Ok(self.0.reset().await?)
    }
    async fn app_prepare_quit(&self, req: PrepareQuitReq) -> ApiResult<Vec<OutboxItem>> {
        Ok(self.0.prepare_quit(req).await?)
    }
    async fn app_open_url(&self, req: OpenUrlReq) -> ApiResult<OpenUrlRes> {
        Ok(self.0.open_url(req).await?)
    }
    async fn app_diagnostics(&self, _: Empty) -> ApiResult<Diagnostics> {
        Ok(self.0.diagnostics().await?)
    }
    async fn settings_set(&self, req: Settings) -> ApiResult<Settings> {
        Ok(self.0.set_settings(req).await?)
    }

    async fn settings_try_proxy(&self, req: ProxySettings) -> ApiResult<Empty> {
        setup::try_proxy(&self.0.session()?, req).await?;
        Ok(Empty {})
    }

    async fn accounts_discover(&self, req: DiscoverReq) -> ApiResult<Discovery> {
        Ok(setup::discover(&self.0.session()?, req).await?)
    }
    async fn accounts_find_bridge(&self, req: FindBridgeReq) -> ApiResult<BridgeSearch> {
        Ok(setup::find_bridge(&self.0.session()?, req).await?)
    }
    async fn accounts_add(&self, req: AddAccountReq) -> ApiResult<Account> {
        Ok(setup::add(&self.0.session()?, req).await?)
    }
    async fn accounts_update(&self, req: UpdateAccountReq) -> ApiResult<Account> {
        Ok(setup::update(&self.0.session()?, req).await?)
    }
    async fn accounts_reorder(&self, req: ReorderAccountsReq) -> ApiResult<Empty> {
        accounts::reorder(&self.0.session()?, req).await?;
        Ok(Empty {})
    }
    async fn accounts_remove(&self, req: AccountRef) -> ApiResult<Empty> {
        setup::remove(&self.0.session()?, req).await?;
        Ok(Empty {})
    }
    async fn accounts_oauth_start(&self, req: OAuthStartReq) -> ApiResult<OAuthStartRes> {
        Ok(setup::oauth_start(&self.0.session()?, req).await?)
    }
    async fn accounts_oauth_providers(&self, _: Empty) -> ApiResult<Vec<OAuthProviderInfo>> {
        Ok(setup::oauth_providers(&self.0.session()?).await?)
    }
    async fn accounts_cancel_setup(&self, _: Empty) -> ApiResult<Empty> {
        setup::cancel(&self.0.session()?).await?;
        Ok(Empty {})
    }
    async fn accounts_oauth_cancel(&self, req: OAuthFlowRef) -> ApiResult<Empty> {
        setup::oauth_cancel(&self.0.session()?, req).await?;
        Ok(Empty {})
    }
    async fn accounts_trust_certificate(&self, req: TrustCertificateReq) -> ApiResult<Empty> {
        setup::trust_certificate(&self.0.session()?, req).await?;
        Ok(Empty {})
    }
    async fn accounts_sync_now(&self, req: SyncNowReq) -> ApiResult<Empty> {
        accounts::sync_now(&self.0.session()?, req).await?;
        Ok(Empty {})
    }
    async fn accounts_quota(&self, req: AccountRef) -> ApiResult<Option<Quota>> {
        Ok(accounts::quota(&self.0.session()?, req).await?)
    }
    async fn accounts_vacation(&self, req: AccountRef) -> ApiResult<Vacation> {
        Ok(accounts::vacation(&self.0.session()?, req).await?)
    }
    async fn accounts_set_vacation(&self, req: SetVacationReq) -> ApiResult<Empty> {
        accounts::set_vacation(&self.0.session()?, req).await?;
        Ok(Empty {})
    }
    async fn identities_save(&self, req: Identity) -> ApiResult<Identity> {
        Ok(accounts::save_identity(&self.0.session()?, req).await?)
    }
    async fn identities_delete(&self, req: IdentityRef) -> ApiResult<Empty> {
        accounts::delete_identity(&self.0.session()?, req).await?;
        Ok(Empty {})
    }
    async fn mailboxes_list(&self, _: Empty) -> ApiResult<Vec<Mailbox>> {
        Ok(mailboxes::list(&self.0.session()?).await?)
    }
    async fn mailboxes_create(&self, req: CreateMailboxReq) -> ApiResult<Mailbox> {
        Ok(mailboxes::create(&self.0.session()?, req).await?)
    }
    async fn mailboxes_update(&self, req: UpdateMailboxReq) -> ApiResult<Mailbox> {
        Ok(mailboxes::update(&self.0.session()?, req).await?)
    }
    async fn mailboxes_delete(&self, req: MailboxRef) -> ApiResult<Empty> {
        mailboxes::delete(&self.0.session()?, req).await?;
        Ok(Empty {})
    }
    async fn mailboxes_empty(&self, req: MailboxRef) -> ApiResult<Empty> {
        mailboxes::empty(&self.0.session()?, req).await?;
        Ok(Empty {})
    }
    async fn mailboxes_export(&self, req: ExportMailboxReq) -> ApiResult<SavedPaths> {
        Ok(mailboxes::export(&self.0.session()?, req).await?)
    }
    async fn mailboxes_cancel_export(&self, _: Empty) -> ApiResult<Empty> {
        mailboxes::cancel_export(&self.0.session()?).await?;
        Ok(Empty {})
    }
    async fn mailboxes_import(&self, req: ImportMailReq) -> ApiResult<ImportMailRes> {
        Ok(mailboxes::import(&self.0.session()?, req).await?)
    }
    async fn mailboxes_cancel_import(&self, _: Empty) -> ApiResult<Empty> {
        mailboxes::cancel_import(&self.0.session()?).await?;
        Ok(Empty {})
    }
    async fn threads_list(&self, req: ListReq) -> ApiResult<ThreadPage> {
        Ok(lists::list(&self.0.session()?, req).await?)
    }
    async fn threads_get(&self, req: ThreadRef) -> ApiResult<ThreadDetail> {
        Ok(reading::thread(&self.0.session()?, req).await?)
    }
    async fn messages_body(&self, req: BodyReq) -> ApiResult<MessageBody> {
        Ok(reading::body(&self.0.session()?, req).await?)
    }
    async fn messages_source(&self, req: MessageRef) -> ApiResult<SourceRes> {
        Ok(reading::source(&self.0.session()?, req).await?)
    }
    async fn messages_export(&self, req: ExportReq) -> ApiResult<SavedPaths> {
        Ok(reading::export(&self.0.session()?, req).await?)
    }
    async fn messages_unsubscribe(&self, req: MessageRef) -> ApiResult<UnsubscribeRes> {
        Ok(reading::unsubscribe(&self.0.session()?, req).await?)
    }
    async fn messages_respond_invite(&self, req: RespondInviteReq) -> ApiResult<RespondInviteRes> {
        Ok(reading::respond_invite(&self.0.session()?, req).await?)
    }
    async fn messages_send_receipt(&self, req: MessageRef) -> ApiResult<Empty> {
        reading::send_receipt(&self.0.session()?, req).await?;
        Ok(Empty {})
    }
    async fn attachments_open(&self, req: OpenAttachmentReq) -> ApiResult<OpenAttachmentRes> {
        Ok(reading::attachment_open(&self.0.session()?, req).await?)
    }
    async fn attachments_save(&self, req: SaveAttachmentsReq) -> ApiResult<SavedPaths> {
        Ok(reading::attachment_save(&self.0.session()?, req).await?)
    }
    async fn senders_trust(&self, req: TrustSenderReq) -> ApiResult<Empty> {
        reading::sender_trust(&self.0.session()?, req).await?;
        Ok(Empty {})
    }
    async fn senders_block(&self, req: BlockSenderReq) -> ApiResult<Empty> {
        reading::sender_block(&self.0.session()?, req).await?;
        Ok(Empty {})
    }
    async fn senders_list(&self, _: Empty) -> ApiResult<Vec<SenderEntry>> {
        Ok(reading::sender_list(&self.0.session()?).await?)
    }
    async fn actions_apply(&self, req: ActionReq) -> ApiResult<ActionRes> {
        Ok(actions::apply(&self.0.session()?, req).await?)
    }
    async fn actions_undo(&self, req: UndoReq) -> ApiResult<Empty> {
        actions::undo(&self.0.session()?, req).await?;
        Ok(Empty {})
    }
    async fn search_suggest(&self, req: SuggestReq) -> ApiResult<Vec<Suggestion>> {
        Ok(search::suggest(&self.0.session()?, req).await?)
    }
    async fn search_forget(&self, req: ForgetSearchReq) -> ApiResult<Empty> {
        self.0
            .session()?
            .store
            .forget_search(req.query.as_deref())
            .await?;
        Ok(Empty {})
    }
    async fn compose_start(&self, req: ComposeReq) -> ApiResult<Draft> {
        Ok(writing::start(&self.0.session()?, req).await?)
    }
    async fn drafts_get(&self, req: DraftRef) -> ApiResult<Draft> {
        Ok(writing::draft_get(&self.0.session()?, req).await?)
    }
    async fn drafts_save(&self, req: SaveDraftReq) -> ApiResult<SaveDraftRes> {
        Ok(writing::draft_save(&self.0.session()?, req).await?)
    }
    async fn drafts_discard(&self, req: DraftRef) -> ApiResult<ActionRes> {
        Ok(writing::draft_discard(&self.0.session()?, req).await?)
    }
    async fn drafts_attach(&self, req: AttachReq) -> ApiResult<DraftAttachment> {
        Ok(writing::draft_attach(&self.0.session()?, req).await?)
    }
    async fn drafts_detach(&self, req: DetachReq) -> ApiResult<Empty> {
        writing::draft_detach(&self.0.session()?, req).await?;
        Ok(Empty {})
    }
    async fn compose_send(&self, req: SendReq) -> ApiResult<SendRes> {
        Ok(outbox::send(&self.0.session()?, req).await?)
    }
    async fn compose_check_recipients(
        &self,
        req: RecipientCheckReq,
    ) -> ApiResult<Vec<RecipientCheck>> {
        Ok(keys::check_recipients(&self.0.session()?, req).await?)
    }
    async fn outbox_list(&self, _: Empty) -> ApiResult<Vec<OutboxItem>> {
        Ok(outbox::list(&self.0.session()?).await?)
    }
    async fn outbox_cancel(&self, req: OutboxRef) -> ApiResult<Draft> {
        Ok(outbox::cancel(&self.0.session()?, req).await?)
    }
    async fn outbox_send_now(&self, req: OutboxRef) -> ApiResult<Empty> {
        outbox::send_now(&self.0.session()?, req).await?;
        Ok(Empty {})
    }
    async fn outbox_settle(&self, req: OutboxRef) -> ApiResult<Empty> {
        outbox::settle(&self.0.session()?, req).await?;
        Ok(Empty {})
    }
    async fn templates_save(&self, req: Template) -> ApiResult<Template> {
        Ok(writing::save_template(&self.0.session()?, req).await?)
    }
    async fn templates_delete(&self, req: TemplateRef) -> ApiResult<Empty> {
        writing::delete_template(&self.0.session()?, req).await?;
        Ok(Empty {})
    }
    async fn contacts_suggest(&self, req: ContactQuery) -> ApiResult<Vec<Contact>> {
        Ok(people::suggest(&self.0.session()?, req).await?)
    }
    async fn contacts_list(&self, req: ContactListReq) -> ApiResult<ContactPage> {
        Ok(people::list(&self.0.session()?, req).await?)
    }
    async fn contacts_save(&self, req: Contact) -> ApiResult<Contact> {
        Ok(people::save(&self.0.session()?, req).await?)
    }
    async fn contacts_delete(&self, req: ContactRef) -> ApiResult<Empty> {
        people::delete(&self.0.session()?, req).await?;
        Ok(Empty {})
    }
    async fn contacts_import(&self, req: ImportReq) -> ApiResult<ImportRes> {
        Ok(people::import(&self.0.session()?, req).await?)
    }
    async fn contacts_export(&self, req: ExportContactsReq) -> ApiResult<Empty> {
        people::export(&self.0.session()?, req).await?;
        Ok(Empty {})
    }
    async fn rules_list(&self, _: Empty) -> ApiResult<Vec<Rule>> {
        Ok(rules::list(&self.0.session()?).await?)
    }
    async fn rules_save(&self, req: Rule) -> ApiResult<Rule> {
        Ok(rules::save(&self.0.session()?, req).await?)
    }
    async fn rules_delete(&self, req: RuleRef) -> ApiResult<Empty> {
        rules::delete(&self.0.session()?, req).await?;
        Ok(Empty {})
    }
    async fn rules_reorder(&self, req: ReorderRulesReq) -> ApiResult<Empty> {
        rules::reorder(&self.0.session()?, req).await?;
        Ok(Empty {})
    }
    async fn rules_run(&self, req: RuleRef) -> ApiResult<ActionRes> {
        Ok(rules::run(&self.0.session()?, req).await?)
    }
    async fn keys_list(&self, _: Empty) -> ApiResult<Vec<Key>> {
        Ok(keys::list(&self.0.session()?).await?)
    }
    async fn keys_generate(&self, req: GenerateKeyReq) -> ApiResult<Key> {
        Ok(keys::generate(&self.0.session()?, req).await?)
    }
    async fn keys_import(&self, req: ImportKeyReq) -> ApiResult<ImportKeyRes> {
        Ok(keys::import(&self.0.session()?, req).await?)
    }
    async fn keys_export(&self, req: ExportKeyReq) -> ApiResult<ExportKeyRes> {
        Ok(keys::export(&self.0.session()?, req).await?)
    }
    async fn keys_set_trust(&self, req: SetTrustReq) -> ApiResult<Empty> {
        keys::set_trust(&self.0.session()?, req).await?;
        Ok(Empty {})
    }
    async fn keys_set_expiry(&self, req: KeyExpiryReq) -> ApiResult<Key> {
        Ok(keys::set_expiry(&self.0.session()?, req).await?)
    }
    async fn keys_revoke(&self, req: RevokeKeyReq) -> ApiResult<Key> {
        Ok(keys::revoke(&self.0.session()?, req).await?)
    }
    async fn keys_delete(&self, req: KeyRef) -> ApiResult<Empty> {
        keys::delete(&self.0.session()?, req).await?;
        Ok(Empty {})
    }
    async fn keys_lookup(&self, req: LookupKeyReq) -> ApiResult<Vec<Key>> {
        Ok(keys::lookup(&self.0.session()?, req).await?)
    }

    async fn calendars_list(&self, _: Empty) -> ApiResult<Calendars> {
        Ok(calendar::list(&self.0.session()?).await?)
    }
    async fn calendars_sync_now(&self, _: Empty) -> ApiResult<Empty> {
        calendar::sync_now(&self.0.session()?).await?;
        Ok(Empty {})
    }
    async fn calendars_look(&self, req: AccountRef) -> ApiResult<CalendarOffer> {
        Ok(calendar::look(&self.0.session()?, req).await?)
    }
    async fn calendars_oauth_start(&self, req: AccountRef) -> ApiResult<OAuthStartRes> {
        Ok(calendar::oauth_start(&self.0.session()?, req).await?)
    }
    async fn calendars_connect(&self, req: ConnectCalendarsReq) -> ApiResult<CalendarSource> {
        Ok(calendar::connect(&self.0.session()?, req).await?)
    }
    async fn calendars_add_server(&self, req: AddCalendarServerReq) -> ApiResult<CalendarSource> {
        Ok(calendar::add_server(&self.0.session()?, req).await?)
    }
    async fn calendars_update_source(
        &self,
        req: UpdateCalendarSourceReq,
    ) -> ApiResult<CalendarSource> {
        Ok(calendar::update_source(&self.0.session()?, req).await?)
    }
    async fn calendars_disconnect(&self, req: CalendarSourceRef) -> ApiResult<Empty> {
        calendar::disconnect(&self.0.session()?, req).await?;
        Ok(Empty {})
    }
    async fn calendars_update(&self, req: UpdateCalendarReq) -> ApiResult<Calendar> {
        Ok(calendar::update(&self.0.session()?, req).await?)
    }
    async fn events_list(&self, req: EventListReq) -> ApiResult<EventPage> {
        Ok(calendar::list_events(&self.0.session()?, req).await?)
    }
    async fn events_get(&self, req: EventRef) -> ApiResult<EventDetail> {
        Ok(calendar::get(&self.0.session()?, req).await?)
    }
    async fn events_save(&self, req: SaveEventReq) -> ApiResult<EventSaved> {
        Ok(calendar::save(&self.0.session()?, req).await?)
    }
    async fn events_move(&self, req: MoveEventReq) -> ApiResult<EventSaved> {
        Ok(calendar::r#move(&self.0.session()?, req).await?)
    }
    async fn events_delete(&self, req: DeleteEventReq) -> ApiResult<EventSaved> {
        Ok(calendar::delete(&self.0.session()?, req).await?)
    }
    async fn events_undo(&self, req: UndoEventReq) -> ApiResult<Empty> {
        calendar::undo(&self.0.session()?, req).await?;
        Ok(Empty {})
    }
    async fn events_settle(&self, req: SettleEventReq) -> ApiResult<Empty> {
        calendar::settle(&self.0.session()?, req).await?;
        Ok(Empty {})
    }
}
