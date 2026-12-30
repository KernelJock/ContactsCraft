//! Apple iCloud CardDAV connector (thin wrapper over [`GenericCardDavConnector`]).

use contactscraft_core::{CanonicalContact, ProviderKind, ProviderLink};

use crate::carddav::{CardDavPreset, GenericCardDavConnector};
use crate::types::{
    BoxFuture, ProviderClient, ProviderCredentials, PullResult, PushResult, RemoteContactRecord,
    SyncError,
};

/// Default Apple iCloud CardDAV endpoint.
pub const ICLOUD_CARDDAV_BASE: &str = "https://contacts.icloud.com";

/// Pure-Rust Apple iCloud CardDAV connector.
#[derive(Clone)]
pub struct ICloudConnector {
    inner: GenericCardDavConnector,
}

impl Default for ICloudConnector {
    fn default() -> Self {
        Self::new(ICLOUD_CARDDAV_BASE)
    }
}

impl ICloudConnector {
    /// Construct a CardDAV connector targeting `base_url`.
    #[must_use]
    pub fn new(base_url: &str) -> Self {
        Self {
            inner: GenericCardDavConnector::new(CardDavPreset::ICloud, base_url),
        }
    }

    /// Pin a discovered or test addressbook URL directly.
    #[must_use]
    pub fn with_addressbook_url(self, url: &str) -> Self {
        Self {
            inner: self.inner.with_addressbook_url(url),
        }
    }

    /// Discover the user's primary CardDAV addressbook URL via RFC 6352 `PROPFIND` chain.
    pub async fn discover_addressbook(
        &self,
        creds: &ProviderCredentials,
    ) -> Result<String, SyncError> {
        self.inner.discover_addressbook(creds).await
    }

    /// Pull contacts and Apple `KIND:group` vCards using CardDAV `REPORT`.
    pub async fn pull_addressbook(
        &self,
        creds: &ProviderCredentials,
    ) -> Result<PullResult, SyncError> {
        self.inner.pull_addressbook_with_token(creds, None).await
    }

    /// Pull contacts and Apple `KIND:group` vCards using `<d:sync-collection>` when
    /// `sync_token` is supplied, automatically falling back to a full `addressbook-query`.
    pub async fn pull_addressbook_with_token(
        &self,
        creds: &ProviderCredentials,
        sync_token: Option<&str>,
    ) -> Result<PullResult, SyncError> {
        self.inner
            .pull_addressbook_with_token(creds, sync_token)
            .await
    }

    /// Push a canonical contact as vCard 3.0 with `<= 135 KB` JPEG photo.
    pub async fn push_contact(
        &self,
        creds: &ProviderCredentials,
        contact: &CanonicalContact,
        existing_link: Option<&ProviderLink>,
    ) -> Result<PushResult, SyncError> {
        self.inner
            .push_contact(creds, contact, existing_link, &[])
            .await
    }

    /// Push an Apple CardDAV `KIND:group` vCard.
    pub async fn push_group(
        &self,
        creds: &ProviderCredentials,
        group_uid: &str,
        name: &str,
        member_uids: &[String],
    ) -> Result<String, SyncError> {
        self.inner
            .push_group(creds, group_uid, name, member_uids)
            .await?
            .ok_or_else(|| SyncError::Http("iCloud group push skipped".to_owned()))
    }

    /// Delete a contact or group vCard from iCloud CardDAV.
    pub async fn delete_resource(
        &self,
        creds: &ProviderCredentials,
        remote_id: &str,
    ) -> Result<bool, SyncError> {
        self.inner
            .delete_resource_with_etag(creds, remote_id, None)
            .await
    }

    /// Delete a contact or group vCard from iCloud CardDAV, optionally guarding with `If-Match`.
    pub async fn delete_resource_with_etag(
        &self,
        creds: &ProviderCredentials,
        remote_id: &str,
        etag: Option<&str>,
    ) -> Result<bool, SyncError> {
        self.inner
            .delete_resource_with_etag(creds, remote_id, etag)
            .await
    }
}

impl ProviderClient for ICloudConnector {
    fn provider(&self) -> ProviderKind {
        ProviderKind::ICloud
    }

    fn pull<'a>(
        &'a self,
        creds: &'a ProviderCredentials,
        sync_token: Option<&'a str>,
    ) -> BoxFuture<'a, Result<PullResult, SyncError>> {
        self.inner.pull(creds, sync_token)
    }

    fn push<'a>(
        &'a self,
        creds: &'a ProviderCredentials,
        contact: &'a CanonicalContact,
        existing_link: Option<&'a ProviderLink>,
        existing_remote: &'a [RemoteContactRecord],
        group_names: &'a [String],
    ) -> BoxFuture<'a, Result<PushResult, SyncError>> {
        self.inner
            .push(creds, contact, existing_link, existing_remote, group_names)
    }

    fn delete_contact<'a>(
        &'a self,
        creds: &'a ProviderCredentials,
        remote_id: &'a str,
    ) -> BoxFuture<'a, Result<bool, SyncError>> {
        self.inner.delete_contact(creds, remote_id)
    }

    fn delete_group<'a>(
        &'a self,
        creds: &'a ProviderCredentials,
        remote_id: &'a str,
    ) -> BoxFuture<'a, Result<bool, SyncError>> {
        self.inner.delete_group(creds, remote_id)
    }

    fn push_group<'a>(
        &'a self,
        creds: &'a ProviderCredentials,
        group_id: &'a str,
        name: &'a str,
        existing_remote_id: Option<&'a str>,
        member_remote_ids: &'a [String],
    ) -> BoxFuture<'a, Result<Option<String>, SyncError>> {
        ProviderClient::push_group(
            &self.inner,
            creds,
            group_id,
            name,
            existing_remote_id,
            member_remote_ids,
        )
    }
}
