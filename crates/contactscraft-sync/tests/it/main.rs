use std::collections::{BTreeMap, HashMap};
use std::io::Cursor;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use contactscraft_core::{
    AccountConfig, AccountProfile, CanonicalContact, ContactProfile, EmailEntry,
    MASS_DELETE_THRESHOLD, PhoneEntry, ProviderKind, ProviderLink, SyncDirection,
};
use contactscraft_sync::{
    BoxFuture, GoogleConnector, HubState, HubSyncEngine, ICloudConnector, LoopbackOAuthListener,
    M365Connector, PkcePair, ProviderClient, ProviderCredentials, PullResult, PushBatchItem,
    PushResult, RemoteContactRecord, SyncError, SyncRunParams, TokenExchangeParams, V1Provider,
    build_google_auth_url, build_m365_auth_url, exchange_oauth_code,
    extract_google_contact_source_etag, extract_google_person_etag, find_existing_google_match,
    graph_json_to_record, is_system_group_resource, prepare_icloud_photo_jpeg,
    prepare_m365_photo_jpeg, sanitize_google_contact_metadata,
};
use image::{ImageFormat, Rgb, RgbImage};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use uuid::Uuid;

fn tiny_png_bytes(width: u32, height: u32) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut img = RgbImage::new(width, height);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = Rgb([(x % 255) as u8, (y % 255) as u8, 128]);
    }
    let mut buf = Vec::new();
    img.write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)?;
    Ok(buf)
}

async fn spawn_mock_server(
    handler: impl Fn(String, String) -> (u16, String, String, Vec<(String, String)>)
    + Send
    + Sync
    + 'static,
) -> Result<(String, Arc<Mutex<Vec<String>>>), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = Arc::clone(&seen);
    let handler = Arc::new(handler);

    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = vec![0u8; 65_536];
            let Ok(n) = sock.read(&mut buf).await else {
                continue;
            };
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let first_line = req.lines().next().unwrap_or("").to_owned();
            let mut parts = first_line.split_whitespace();
            let method = parts.next().unwrap_or("").to_owned();
            let path = parts.next().unwrap_or("").to_owned();
            if let Ok(mut guard) = seen_clone.lock() {
                guard.push(format!("{method} {path}"));
            }
            let (status, content_type, body, extra_headers) = handler(method, path);
            let mut resp = format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n",
                body.len()
            );
            for (k, v) in extra_headers {
                resp.push_str(&format!("{k}: {v}\r\n"));
            }
            resp.push_str("\r\n");
            resp.push_str(&body);
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
    });

    Ok((format!("http://127.0.0.1:{port}"), seen))
}

fn oauth_creds() -> ProviderCredentials {
    ProviderCredentials::OAuth2 {
        client_id: "synthetic-client".to_owned(),
        client_secret: None,
        tenant_id: Some("common".to_owned()),
        access_token: "synthetic-token".to_owned(),
        refresh_token: Some("synthetic-refresh".to_owned()),
        expires_at: Some(Utc::now() + chrono::Duration::hours(1)),
        email: Some("user@example.com".to_owned()),
    }
}

#[test]
fn v1_providers_and_photo_sizing() -> Result<(), Box<dyn std::error::Error>> {
    let kinds: Vec<ProviderKind> = V1Provider::all()
        .into_iter()
        .map(V1Provider::as_provider_kind)
        .collect();
    assert!(kinds.contains(&ProviderKind::Google));
    assert!(kinds.contains(&ProviderKind::ICloud));
    assert!(kinds.contains(&ProviderKind::M365));

    let png = tiny_png_bytes(800, 600)?;
    let icloud_jpeg = prepare_icloud_photo_jpeg(&png)?;
    assert!(icloud_jpeg.len() <= 135_000);

    let m365_jpeg = prepare_m365_photo_jpeg(&png)?;
    let decoded = image::load_from_memory(&m365_jpeg)?;
    assert!(decoded.width() <= 512 && decoded.height() <= 512);
    Ok(())
}

#[test]
fn google_etag_and_system_group_rules() -> Result<(), Box<dyn std::error::Error>> {
    let person = json!({
        "metadata": {
            "sources": [
                { "type": "PROFILE", "etag": "profile-etag-wrong" },
                { "type": "CONTACT", "etag": "contact-etag-right" }
            ]
        }
    });
    assert_eq!(
        extract_google_contact_source_etag(&person).as_deref(),
        Some("contact-etag-right")
    );
    assert!(is_system_group_resource("contactGroups/myContacts"));
    assert!(!is_system_group_resource("contactGroups/user123"));

    let existing = vec![RemoteContactRecord {
        remote_id: "people/42".to_owned(),
        phones: vec![PhoneEntry {
            label: "Mobile".to_owned(),
            number: "+14155550199".to_owned(),
            country_code: None,
        }],
        ..RemoteContactRecord::default()
    }];
    let cand = CanonicalContact {
        first_name: "Casey".to_owned(),
        last_name: "Example".to_owned(),
        phones: vec![PhoneEntry {
            label: "Mobile".to_owned(),
            number: "(415) 555-0199".to_owned(),
            country_code: None,
        }],
        ..CanonicalContact::default()
    };
    assert_eq!(
        find_existing_google_match(&cand, &existing).as_deref(),
        Some("people/42")
    );
    Ok(())
}

#[tokio::test]
async fn google_connector_pull_update_delete_and_photo() -> Result<(), Box<dyn std::error::Error>> {
    let (base, seen) = spawn_mock_server(|method, path| {
        if method == "GET" && path.starts_with("/people/me/connections") {
            let body = json!({
                "connections": [{
                    "resourceName": "people/101",
                    "metadata": { "sources": [{ "type": "CONTACT", "etag": "etag-101" }] },
                    "names": [{ "givenName": "Ada", "familyName": "Lovelace" }],
                    "emailAddresses": [{ "value": "ada@example.org", "type": "work" }]
                }],
                "nextSyncToken": "tok-1"
            })
            .to_string();
            return (200, "application/json".to_owned(), body, Vec::new());
        }
        if method == "GET" && path.starts_with("/contactGroups") {
            let body = json!({
                "contactGroups": [
                    { "resourceName": "contactGroups/myContacts", "groupType": "SYSTEM_CONTACT_GROUP", "name": "My Contacts" },
                    { "resourceName": "contactGroups/vip", "groupType": "USER_CONTACT_GROUP", "name": "VIP" }
                ]
            })
            .to_string();
            return (200, "application/json".to_owned(), body, Vec::new());
        }
        if method == "POST" && path == "/people:batchUpdateContacts" {
            let body = json!({
                "updateResult": {
                    "people/101": { "person": { "metadata": { "sources": [{ "type": "CONTACT", "etag": "etag-102" }] } } }
                }
            })
            .to_string();
            return (200, "application/json".to_owned(), body, Vec::new());
        }
        if method == "POST" && path == "/people:batchDeleteContacts" {
            return (500, "application/json".to_owned(), "{}".to_owned(), Vec::new());
        }
        if method == "PATCH" && path.ends_with(":updateContactPhoto") {
            return (200, "application/json".to_owned(), "{}".to_owned(), Vec::new());
        }
        (404, "text/plain".to_owned(), "not found".to_owned(), Vec::new())
    })
    .await?;

    let creds = oauth_creds();
    let conn = GoogleConnector::new(&base).with_backoff_ms(vec![1]);

    let pulled = conn.pull_connections(&creds, None).await?;
    assert_eq!(pulled.records.len(), 1);
    assert_eq!(pulled.records[0].etag.as_deref(), Some("etag-101"));
    assert_eq!(pulled.groups.len(), 1);
    assert_eq!(pulled.groups[0].name, "VIP");

    // Non-2xx on batchDeleteContacts MUST surface an error.
    let del_res = conn
        .batch_delete_contacts(&creds, &["people/101".to_owned()])
        .await;
    assert!(del_res.is_err());

    // Photo upload returns local hash to prevent re-encoding loops.
    let av_hash = conn
        .update_contact_photo(&creds, "people/101", b"fake-jpeg", Some("local-sha-1"))
        .await?;
    assert_eq!(av_hash.as_deref(), Some("local-sha-1"));

    // Duplicate update keys are deduplicated before hitting batchUpdateContacts.
    let etags = conn
        .batch_update_contacts(
            &creds,
            &[
                ("people/101".to_owned(), json!({"names": []})),
                (
                    "people/101".to_owned(),
                    json!({"names": [{"givenName": "Ada"}]}),
                ),
            ],
        )
        .await?;
    assert_eq!(
        etags.get("people/101").and_then(|v| v.as_deref()),
        Some("etag-102")
    );
    assert!(seen.lock().ok().is_some_and(|v| v.len() >= 4));
    Ok(())
}

#[tokio::test]
async fn icloud_carddav_pull_403_skip_and_404_recreate() -> Result<(), Box<dyn std::error::Error>> {
    let calls = Arc::new(Mutex::new(0usize));
    let calls_clone = Arc::clone(&calls);
    let (base, _seen) = spawn_mock_server(move |method, path| {
        if method == "REPORT" {
            let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:" xmlns:card="urn:ietf:params:xml:ns:carddav">
  <d:response>
    <d:href>/book/11111111-1111-4111-8111-111111111111.vcf</d:href>
    <d:propstat>
      <d:prop>
        <d:getetag>"etag-ic-1"</d:getetag>
        <card:address-data>BEGIN:VCARD
VERSION:3.0
UID:11111111-1111-4111-8111-111111111111
FN:Grace Hopper
EMAIL:grace@example.net
END:VCARD</card:address-data>
      </d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
</d:multistatus>"#;
            return (
                207,
                "application/xml".to_owned(),
                xml.to_owned(),
                Vec::new(),
            );
        }
        if method == "PUT" && path.contains("forbidden") {
            return (
                403,
                "text/plain".to_owned(),
                "forbidden".to_owned(),
                Vec::new(),
            );
        }
        if method == "PUT" {
            let mut count = 0usize;
            if let Ok(mut g) = calls_clone.lock() {
                *g += 1;
                count = *g;
            }
            if path.contains("stale-missing") && count == 1 {
                return (
                    404,
                    "text/plain".to_owned(),
                    "missing".to_owned(),
                    Vec::new(),
                );
            }
            return (
                201,
                "text/plain".to_owned(),
                String::new(),
                vec![("ETag".to_owned(), "\"etag-ic-new\"".to_owned())],
            );
        }
        (404, "text/plain".to_owned(), "nope".to_owned(), Vec::new())
    })
    .await?;

    let creds = ProviderCredentials::AppPassword {
        apple_id: "user@example.com".to_owned(),
        app_password: "abcd-efgh-ijkl-mnop".to_owned(),
    };
    let conn = ICloudConnector::new(&base).with_addressbook_url(&format!("{base}/book"));

    let pulled = conn.pull_addressbook(&creds).await?;
    assert_eq!(pulled.records.len(), 1);
    assert_eq!(pulled.records[0].first_name, "Grace");

    let contact = CanonicalContact {
        first_name: "Grace".to_owned(),
        last_name: "Hopper".to_owned(),
        avatar_bytes: Some(tiny_png_bytes(300, 300)?),
        avatar_hash: Some("av-ic".to_owned()),
        ..CanonicalContact::default()
    };

    // 403 skips cleanly without error.
    let forbidden_link = ProviderLink {
        provider: ProviderKind::ICloud,
        remote_id: "/book/forbidden.vcf".to_owned(),
        etag: None,
        last_synced_hash: None,
        last_synced_avatar_hash: None,
        last_pushed_photo_hash: None,
        last_pushed_at: None,
        raw_vcard: None,
        read_only: false,
        read_only_reason: None,
        metadata: BTreeMap::new(),
    };
    let skipped = conn
        .push_contact(&creds, &contact, Some(&forbidden_link))
        .await?;
    assert!(skipped.skipped);

    // 404 falls back to canonical UUIDv4 PUT.
    let missing_link = ProviderLink {
        remote_id: "/book/stale-missing.vcf".to_owned(),
        ..forbidden_link
    };
    let recreated = conn
        .push_contact(&creds, &contact, Some(&missing_link))
        .await?;
    assert!(!recreated.skipped);
    assert_eq!(recreated.etag.as_deref(), Some("etag-ic-new"));
    Ok(())
}

#[tokio::test]
async fn m365_graph_pull_categories_push_and_photo() -> Result<(), Box<dyn std::error::Error>> {
    let (base, seen) = spawn_mock_server(|method, path| {
        if method == "GET" && path.starts_with("/me/contacts") {
            let body = json!({
                "value": [{
                    "id": "m365-1",
                    "@odata.etag": "W/\"etag-m1\"",
                    "givenName": "Elena",
                    "surname": "Rostova",
                    "emailAddresses": [{ "address": "elena@example.io" }],
                    "categories": ["Partners"]
                }]
            })
            .to_string();
            return (200, "application/json".to_owned(), body, Vec::new());
        }
        if method == "PATCH" && path == "/me/contacts/m365-1" {
            let body = json!({ "@odata.etag": "W/\"etag-m2\"" }).to_string();
            return (200, "application/json".to_owned(), body, Vec::new());
        }
        if method == "PUT" && path == "/me/contacts/m365-1/photo/$value" {
            return (200, "text/plain".to_owned(), String::new(), Vec::new());
        }
        (404, "text/plain".to_owned(), "nope".to_owned(), Vec::new())
    })
    .await?;

    let creds = oauth_creds();
    let conn = M365Connector::new(&base);

    let pulled = conn.pull_contacts(&creds).await?;
    assert_eq!(pulled.records.len(), 1);
    assert_eq!(pulled.groups.len(), 1);
    assert_eq!(pulled.groups[0].name, "Partners");
    assert!(
        graph_json_to_record(&json!({"id": "x", "givenName": "Test"}))
            .is_some_and(|r| r.remote_id == "x")
    );

    let contact = CanonicalContact {
        first_name: "Elena".to_owned(),
        last_name: "Rostova".to_owned(),
        emails: vec![EmailEntry {
            label: "Work".to_owned(),
            email: "elena@example.io".to_owned(),
        }],
        avatar_bytes: Some(tiny_png_bytes(600, 600)?),
        avatar_hash: Some("av-m365".to_owned()),
        ..CanonicalContact::default()
    };

    // Pre-matches existing Graph record by email instead of calling POST.
    let pushed = conn
        .push_contact(
            &creds,
            &contact,
            None,
            &pulled.records,
            &["Partners".to_owned()],
        )
        .await?;
    assert_eq!(pushed.remote_id, "m365-1");
    assert_eq!(pushed.synced_avatar_hash.as_deref(), Some("av-m365"));
    assert!(seen.lock().ok().is_some_and(|v| {
        v.iter()
            .any(|r| r == "PUT /me/contacts/m365-1/photo/$value")
    }));
    Ok(())
}

#[tokio::test]
async fn oauth_pkce_loopback_validates_state() -> Result<(), Box<dyn std::error::Error>> {
    let pkce = PkcePair::generate();
    assert!(
        build_google_auth_url("cid", "http://localhost:8080/callback", &pkce)?.contains("S256")
    );
    assert!(
        build_m365_auth_url("cid", "common", "http://localhost:8080/callback", &pkce)?
            .contains("Contacts.ReadWrite")
    );

    let listener = LoopbackOAuthListener::bind().await?;
    let redirect = listener.redirect_uri().to_owned();
    let expected_state = pkce.state.clone();
    let server = tokio::spawn(async move {
        listener
            .wait_for_code(&expected_state, Duration::from_secs(5))
            .await
    });

    let client = reqwest::Client::new();
    let resp = client
        .get(format!("{redirect}?code=auth-code-99&state={}", pkce.state))
        .send()
        .await?;
    assert_eq!(resp.status().as_u16(), 200);
    let code = server.await??;
    assert_eq!(code, "auth-code-99");
    Ok(())
}

struct FakeProvider {
    pull_result: PullResult,
    pushed: Arc<Mutex<Vec<String>>>,
}

impl ProviderClient for FakeProvider {
    fn provider(&self) -> ProviderKind {
        ProviderKind::Google
    }

    fn pull<'a>(
        &'a self,
        _creds: &'a ProviderCredentials,
        _sync_token: Option<&'a str>,
    ) -> BoxFuture<'a, Result<PullResult, SyncError>> {
        let res = self.pull_result.clone();
        Box::pin(async move { Ok(res) })
    }

    fn push<'a>(
        &'a self,
        _creds: &'a ProviderCredentials,
        contact: &'a CanonicalContact,
        existing_link: Option<&'a ProviderLink>,
        _existing_remote: &'a [RemoteContactRecord],
        _group_names: &'a [String],
    ) -> BoxFuture<'a, Result<PushResult, SyncError>> {
        if let Ok(mut g) = self.pushed.lock() {
            g.push(contact.first_name.clone());
        }
        let remote_id = existing_link
            .map(|l| l.remote_id.clone())
            .unwrap_or_else(|| format!("people/{}", contact.id));
        let av_hash = contact.avatar_hash.clone();
        Box::pin(async move {
            Ok(PushResult {
                remote_id,
                etag: Some("etag-next".to_owned()),
                raw_vcard: None,
                conflict: false,
                synced_avatar_hash: av_hash,
                skipped: false,
                skip_reason: None,
                metadata: BTreeMap::new(),
            })
        })
    }

    fn delete_contact<'a>(
        &'a self,
        _creds: &'a ProviderCredentials,
        _remote_id: &'a str,
    ) -> BoxFuture<'a, Result<bool, SyncError>> {
        Box::pin(async { Ok(true) })
    }
}

#[tokio::test]
async fn hub_sync_enforces_mass_delete_guard_and_isolation()
-> Result<(), Box<dyn std::error::Error>> {
    let engine = HubSyncEngine::new();
    let acc = AccountConfig {
        id: "google-work".to_owned(),
        name: "Work Google".to_owned(),
        provider: ProviderKind::Google,
        enabled: true,
        sync_direction: SyncDirection::TwoWay,
        auto_sync_minutes: 15,
        account_profile: AccountProfile::Work,
        scoped_groups: Vec::new(),
        account_email: None,
        server_url: None,
        carddav_preset: None,
        last_error: None,
    };

    let mut contacts = Vec::new();
    let mut deleted_ids = Vec::new();
    for i in 0..=MASS_DELETE_THRESHOLD {
        let rid = format!("people/{i}");
        let mut c = CanonicalContact {
            id: Uuid::new_v4(),
            first_name: format!("User{i}"),
            profile: ContactProfile::Work,
            ..CanonicalContact::default()
        };
        c.links.insert(
            "google-work".to_owned(),
            ProviderLink {
                provider: ProviderKind::Google,
                remote_id: rid.clone(),
                etag: None,
                last_synced_hash: None,
                last_synced_avatar_hash: None,
                last_pushed_photo_hash: None,
                last_pushed_at: None,
                raw_vcard: None,
                read_only: false,
                read_only_reason: None,
                metadata: BTreeMap::new(),
            },
        );
        contacts.push(c);
        deleted_ids.push(rid);
    }

    let mut state = HubState {
        contacts,
        accounts: vec![acc],
        ..HubState::default()
    };
    let pushed = Arc::new(Mutex::new(Vec::new()));
    let mut connectors: HashMap<String, Arc<dyn ProviderClient>> = HashMap::new();
    connectors.insert(
        "google-work".to_owned(),
        Arc::new(FakeProvider {
            pull_result: PullResult {
                deleted_remote_ids: deleted_ids,
                ..PullResult::default()
            },
            pushed,
        }),
    );
    let mut creds = HashMap::new();
    creds.insert("google-work".to_owned(), oauth_creds());

    let blocked = engine
        .sync_with_connectors(
            &mut state,
            &connectors,
            &creds,
            SyncRunParams {
                provider_filter: None,
                force: false,
                now: Utc::now(),
            },
        )
        .await;
    assert!(matches!(
        blocked,
        Err(SyncError::MassDeletionBlocked { .. })
    ));
    assert_eq!(state.contacts.len(), MASS_DELETE_THRESHOLD + 1);

    let forced = engine
        .sync_with_connectors(
            &mut state,
            &connectors,
            &creds,
            SyncRunParams {
                provider_filter: None,
                force: true,
                now: Utc::now(),
            },
        )
        .await?;
    assert_eq!(forced.deleted, MASS_DELETE_THRESHOLD + 1);
    assert!(state.contacts.is_empty());
    Ok(())
}

#[test]
fn v1_provider_icloud_serde_canonical_and_alias() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(serde_json::to_string(&V1Provider::ICloud)?, "\"icloud\"");
    assert_eq!(
        serde_json::from_str::<V1Provider>("\"icloud\"")?,
        V1Provider::ICloud
    );
    assert_eq!(
        serde_json::from_str::<V1Provider>("\"i_cloud\"")?,
        V1Provider::ICloud
    );
    Ok(())
}

struct FlexibleMockClient {
    provider: ProviderKind,
    pull_records: Vec<RemoteContactRecord>,
    push_response: PushResult,
    delete_response: bool,
    pushes: Arc<Mutex<Vec<String>>>,
    deletes: Arc<Mutex<Vec<String>>>,
}

impl ProviderClient for FlexibleMockClient {
    fn provider(&self) -> ProviderKind {
        self.provider
    }

    fn pull<'a>(
        &'a self,
        _creds: &'a ProviderCredentials,
        _sync_token: Option<&'a str>,
    ) -> BoxFuture<'a, Result<PullResult, SyncError>> {
        let records = self.pull_records.clone();
        Box::pin(async move {
            Ok(PullResult {
                records,
                ..PullResult::default()
            })
        })
    }

    fn push<'a>(
        &'a self,
        _creds: &'a ProviderCredentials,
        contact: &'a CanonicalContact,
        _existing_link: Option<&'a ProviderLink>,
        _existing_remote: &'a [RemoteContactRecord],
        _group_names: &'a [String],
    ) -> BoxFuture<'a, Result<PushResult, SyncError>> {
        if let Ok(mut g) = self.pushes.lock() {
            g.push(contact.first_name.clone());
        }
        let resp = self.push_response.clone();
        Box::pin(async move { Ok(resp) })
    }

    fn delete_contact<'a>(
        &'a self,
        _creds: &'a ProviderCredentials,
        remote_id: &'a str,
    ) -> BoxFuture<'a, Result<bool, SyncError>> {
        if let Ok(mut g) = self.deletes.lock() {
            g.push(remote_id.to_owned());
        }
        let ok = self.delete_response;
        Box::pin(async move { Ok(ok) })
    }
}

#[tokio::test]
async fn local_wins_push_preserves_edit_and_readonly_links()
-> Result<(), Box<dyn std::error::Error>> {
    let now = Utc::now();
    let older = now - chrono::Duration::hours(2);
    let newer = now - chrono::Duration::minutes(5);
    let pushes = Arc::new(Mutex::new(Vec::new()));
    let client = Arc::new(FlexibleMockClient {
        provider: ProviderKind::Google,
        pull_records: vec![RemoteContactRecord {
            provider: Some(ProviderKind::Google),
            remote_id: "people/42".to_owned(),
            etag: Some("etag-new".to_owned()),
            first_name: "RemoteName".to_owned(),
            last_name: "Old".to_owned(),
            emails: vec![EmailEntry {
                label: "Work".to_owned(),
                email: "alice@example.org".to_owned(),
            }],
            updated_at: Some(older),
            ..RemoteContactRecord::default()
        }],
        push_response: PushResult {
            remote_id: "people/42".to_owned(),
            etag: Some("etag-after".to_owned()),
            raw_vcard: None,
            conflict: false,
            synced_avatar_hash: None,
            skipped: false,
            skip_reason: None,
            metadata: BTreeMap::new(),
        },
        delete_response: true,
        pushes: Arc::clone(&pushes),
        deletes: Arc::new(Mutex::new(Vec::new())),
    });

    let mut local = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "LocalWins".to_owned(),
        last_name: "Edit".to_owned(),
        emails: vec![EmailEntry {
            label: "Work".to_owned(),
            email: "alice@example.org".to_owned(),
        }],
        updated_at: Some(newer),
        last_pushed_at: Some(older),
        ..CanonicalContact::default()
    };
    local.links.insert(
        "google-1".to_owned(),
        ProviderLink {
            provider: ProviderKind::Google,
            remote_id: "people/42".to_owned(),
            etag: Some("etag-old".to_owned()),
            last_synced_hash: Some("stale".to_owned()),
            last_synced_avatar_hash: None,
            last_pushed_photo_hash: None,
            last_pushed_at: Some(older),
            raw_vcard: None,
            read_only: false,
            read_only_reason: None,
            metadata: BTreeMap::new(),
        },
    );

    let mut state = HubState {
        accounts: vec![AccountConfig {
            id: "google-1".to_owned(),
            name: "Google".to_owned(),
            provider: ProviderKind::Google,
            enabled: true,
            sync_direction: SyncDirection::TwoWay,
            auto_sync_minutes: 15,
            account_profile: AccountProfile::All,
            scoped_groups: Vec::new(),
            account_email: None,
            server_url: None,
            carddav_preset: None,
            last_error: None,
        }],
        contacts: vec![local],
        ..HubState::default()
    };
    let mut connectors: HashMap<String, Arc<dyn ProviderClient>> = HashMap::new();
    connectors.insert("google-1".to_owned(), client);
    let mut creds = HashMap::new();
    creds.insert("google-1".to_owned(), oauth_creds());

    let engine = HubSyncEngine::new();
    let report = engine
        .sync_with_connectors(
            &mut state,
            &connectors,
            &creds,
            SyncRunParams {
                provider_filter: None,
                force: false,
                now,
            },
        )
        .await?;
    assert_eq!(state.contacts[0].first_name, "LocalWins");
    assert_eq!(report.pushed, 1);
    assert_eq!(
        *pushes.lock().map_err(|e| e.to_string())?,
        vec!["LocalWins"]
    );
    Ok(())
}

#[tokio::test]
async fn pre_pull_deletion_and_tombstone_prevents_resurrection()
-> Result<(), Box<dyn std::error::Error>> {
    let deletes = Arc::new(Mutex::new(Vec::new()));
    let client = Arc::new(FlexibleMockClient {
        provider: ProviderKind::Google,
        pull_records: vec![RemoteContactRecord {
            provider: Some(ProviderKind::Google),
            remote_id: "people/deleted".to_owned(),
            first_name: "Ghost".to_owned(),
            last_name: "User".to_owned(),
            ..RemoteContactRecord::default()
        }],
        push_response: PushResult {
            remote_id: "people/unused".to_owned(),
            etag: None,
            raw_vcard: None,
            conflict: false,
            synced_avatar_hash: None,
            skipped: false,
            skip_reason: None,
            metadata: BTreeMap::new(),
        },
        delete_response: true,
        pushes: Arc::new(Mutex::new(Vec::new())),
        deletes: Arc::clone(&deletes),
    });

    let mut provider_ids = BTreeMap::new();
    provider_ids.insert("google-1".to_owned(), "people/deleted".to_owned());
    let mut state = HubState {
        accounts: vec![AccountConfig {
            id: "google-1".to_owned(),
            name: "Google".to_owned(),
            provider: ProviderKind::Google,
            enabled: true,
            sync_direction: SyncDirection::TwoWay,
            auto_sync_minutes: 15,
            account_profile: AccountProfile::All,
            scoped_groups: Vec::new(),
            account_email: None,
            server_url: None,
            carddav_preset: None,
            last_error: None,
        }],
        deleted_contacts: vec![contactscraft_core::DeletedContactTombstone {
            contact_id: Uuid::new_v4().to_string(),
            display_name: Some("Ghost User".to_owned()),
            first_name: Some("Ghost".to_owned()),
            last_name: Some("User".to_owned()),
            company: None,
            emails: Vec::new(),
            phones: Vec::new(),
            provider_ids,
            links: BTreeMap::new(),
            deleted_provider_ids: BTreeMap::new(),
            deleted_at: Utc::now(),
            snapshot: None,
        }],
        ..HubState::default()
    };

    let mut connectors: HashMap<String, Arc<dyn ProviderClient>> = HashMap::new();
    connectors.insert("google-1".to_owned(), client);
    let mut creds = HashMap::new();
    creds.insert("google-1".to_owned(), oauth_creds());

    let report = HubSyncEngine::new()
        .sync_with_connectors(
            &mut state,
            &connectors,
            &creds,
            SyncRunParams {
                provider_filter: None,
                force: false,
                now: Utc::now(),
            },
        )
        .await?;
    assert_eq!(report.deleted, 1);
    assert!(state.contacts.is_empty());
    assert_eq!(
        *deletes.lock().map_err(|e| e.to_string())?,
        vec!["people/deleted"]
    );
    Ok(())
}

#[tokio::test]
async fn multi_account_same_provider_pushes_to_both_accounts()
-> Result<(), Box<dyn std::error::Error>> {
    let p1 = Arc::new(Mutex::new(Vec::new()));
    let p2 = Arc::new(Mutex::new(Vec::new()));
    let c1 = Arc::new(FlexibleMockClient {
        provider: ProviderKind::Google,
        pull_records: Vec::new(),
        push_response: PushResult {
            remote_id: "people/a".to_owned(),
            etag: Some("e1".to_owned()),
            raw_vcard: None,
            conflict: false,
            synced_avatar_hash: None,
            skipped: false,
            skip_reason: None,
            metadata: BTreeMap::new(),
        },
        delete_response: true,
        pushes: Arc::clone(&p1),
        deletes: Arc::new(Mutex::new(Vec::new())),
    });
    let c2 = Arc::new(FlexibleMockClient {
        provider: ProviderKind::Google,
        pull_records: Vec::new(),
        push_response: PushResult {
            remote_id: "people/b".to_owned(),
            etag: Some("e2".to_owned()),
            raw_vcard: None,
            conflict: false,
            synced_avatar_hash: None,
            skipped: false,
            skip_reason: None,
            metadata: BTreeMap::new(),
        },
        delete_response: true,
        pushes: Arc::clone(&p2),
        deletes: Arc::new(Mutex::new(Vec::new())),
    });

    let mut state = HubState {
        accounts: vec![
            AccountConfig {
                id: "google-a".to_owned(),
                name: "Google A".to_owned(),
                provider: ProviderKind::Google,
                enabled: true,
                sync_direction: SyncDirection::TwoWay,
                auto_sync_minutes: 15,
                account_profile: AccountProfile::All,
                scoped_groups: Vec::new(),
                account_email: None,
                server_url: None,
                carddav_preset: None,
                last_error: None,
            },
            AccountConfig {
                id: "google-b".to_owned(),
                name: "Google B".to_owned(),
                provider: ProviderKind::Google,
                enabled: true,
                sync_direction: SyncDirection::TwoWay,
                auto_sync_minutes: 15,
                account_profile: AccountProfile::All,
                scoped_groups: Vec::new(),
                account_email: None,
                server_url: None,
                carddav_preset: None,
                last_error: None,
            },
        ],
        contacts: vec![CanonicalContact {
            id: Uuid::new_v4(),
            first_name: "Shared".to_owned(),
            last_name: "Person".to_owned(),
            create_in_providers: vec!["google".to_owned()],
            ..CanonicalContact::default()
        }],
        ..HubState::default()
    };
    let mut connectors: HashMap<String, Arc<dyn ProviderClient>> = HashMap::new();
    connectors.insert("google-a".to_owned(), c1);
    connectors.insert("google-b".to_owned(), c2);
    let mut creds = HashMap::new();
    creds.insert("google-a".to_owned(), oauth_creds());
    creds.insert("google-b".to_owned(), oauth_creds());

    let report = HubSyncEngine::new()
        .sync_with_connectors(
            &mut state,
            &connectors,
            &creds,
            SyncRunParams {
                provider_filter: None,
                force: false,
                now: Utc::now(),
            },
        )
        .await?;
    assert_eq!(report.pushed, 2);
    assert_eq!(p1.lock().map_err(|e| e.to_string())?.len(), 1);
    assert_eq!(p2.lock().map_err(|e| e.to_string())?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn push_conflict_and_readonly_delete_false_handled_properly()
-> Result<(), Box<dyn std::error::Error>> {
    let client = Arc::new(FlexibleMockClient {
        provider: ProviderKind::MacOs,
        pull_records: Vec::new(),
        push_response: PushResult {
            remote_id: "cn-1".to_owned(),
            etag: None,
            raw_vcard: None,
            conflict: true,
            synced_avatar_hash: None,
            skipped: false,
            skip_reason: None,
            metadata: BTreeMap::new(),
        },
        delete_response: false,
        pushes: Arc::new(Mutex::new(Vec::new())),
        deletes: Arc::new(Mutex::new(Vec::new())),
    });

    let mut provider_ids = BTreeMap::new();
    provider_ids.insert("macos-local".to_owned(), "cn-ro".to_owned());
    let mut state = HubState {
        accounts: vec![AccountConfig {
            id: "macos-local".to_owned(),
            name: "Local macOS Contacts".to_owned(),
            provider: ProviderKind::MacOs,
            enabled: true,
            sync_direction: SyncDirection::TwoWay,
            auto_sync_minutes: 15,
            account_profile: AccountProfile::All,
            scoped_groups: Vec::new(),
            account_email: None,
            server_url: None,
            carddav_preset: None,
            last_error: None,
        }],
        contacts: vec![CanonicalContact {
            id: Uuid::new_v4(),
            first_name: "Conflict".to_owned(),
            last_name: "Card".to_owned(),
            create_in_providers: vec!["macos-local".to_owned()],
            ..CanonicalContact::default()
        }],
        deleted_contacts: vec![contactscraft_core::DeletedContactTombstone {
            contact_id: Uuid::new_v4().to_string(),
            display_name: Some("RO".to_owned()),
            first_name: Some("RO".to_owned()),
            last_name: None,
            company: None,
            emails: Vec::new(),
            phones: Vec::new(),
            provider_ids,
            links: BTreeMap::new(),
            deleted_provider_ids: BTreeMap::new(),
            deleted_at: Utc::now(),
            snapshot: None,
        }],
        ..HubState::default()
    };

    let mut connectors: HashMap<String, Arc<dyn ProviderClient>> = HashMap::new();
    connectors.insert("macos-local".to_owned(), client);
    let mut creds = HashMap::new();
    creds.insert("macos-local".to_owned(), ProviderCredentials::LocalOs);

    let report = HubSyncEngine::new()
        .sync_with_connectors(
            &mut state,
            &connectors,
            &creds,
            SyncRunParams {
                provider_filter: None,
                force: false,
                now: Utc::now(),
            },
        )
        .await?;
    assert_eq!(report.conflicts, 1);
    assert_eq!(report.pushed, 0);
    assert_eq!(report.deleted, 0);
    assert_eq!(report.accounts["macos-local"].skipped, 1);
    assert!(
        state.deleted_contacts[0]
            .provider_ids
            .contains_key("macos-local")
    );
    Ok(())
}

#[tokio::test]
async fn oauth_loopback_ignores_favicon_and_handles_callback()
-> Result<(), Box<dyn std::error::Error>> {
    let listener = LoopbackOAuthListener::bind().await?;
    let redirect = listener.redirect_uri().to_owned();
    assert!(redirect.starts_with("http://127.0.0.1:"));
    let port = url::Url::parse(&redirect)?
        .port()
        .ok_or("missing loopback port")?;
    let state = "csrf-ok-123";

    let sender = tokio::spawn(async move {
        let client = reqwest::Client::new();
        let _ = client
            .get(format!("http://127.0.0.1:{port}/favicon.ico"))
            .send()
            .await;
        let _ = client
            .get(format!(
                "http://127.0.0.1:{port}/callback?code=auth-code-99&state=csrf-ok-123"
            ))
            .send()
            .await;
    });

    let code = listener
        .wait_for_code(state, Duration::from_secs(5))
        .await?;
    sender.await?;
    assert_eq!(code, "auth-code-99");
    Ok(())
}

#[tokio::test]
async fn google_pull_requests_sync_token_recovers_from_410_and_parses_birthday()
-> Result<(), Box<dyn std::error::Error>> {
    let hits = Arc::new(Mutex::new(0usize));
    let hits_clone = Arc::clone(&hits);
    let (base_url, seen) = spawn_mock_server(move |_method, path| {
        if path.contains("/contactGroups") {
            return (
                200,
                "application/json".to_owned(),
                json!({ "contactGroups": [] }).to_string(),
                Vec::new(),
            );
        }
        let mut count = hits_clone.lock().unwrap_or_else(|e| e.into_inner());
        *count += 1;
        if *count == 1 && path.contains("syncToken=expired") {
            return (
                410,
                "application/json".to_owned(),
                json!({ "error": { "message": "syncToken expired" } }).to_string(),
                Vec::new(),
            );
        }
        (
            200,
            "application/json".to_owned(),
            json!({
                "connections": [{
                    "resourceName": "people/bday1",
                    "metadata": { "sources": [{ "type": "CONTACT", "etag": "e-bday" }] },
                    "names": [{ "givenName": "Sam", "familyName": "Lee" }],
                    "birthdays": [{ "date": { "year": 1990, "month": 7, "day": 14 } }],
                    "photos": [{ "default": true, "url": "https://example.invalid/default.png" }]
                }],
                "nextSyncToken": "fresh-token"
            })
            .to_string(),
            Vec::new(),
        )
    })
    .await?;

    let connector = GoogleConnector::new(&base_url).with_backoff_ms(vec![1]);
    let pulled = connector
        .pull_connections(&oauth_creds(), Some("expired"))
        .await?;
    assert_eq!(pulled.next_sync_token.as_deref(), Some("fresh-token"));
    assert_eq!(pulled.records.len(), 1);
    assert_eq!(pulled.records[0].birthday.as_deref(), Some("1990-07-14"));
    assert!(pulled.records[0].avatar_bytes.is_none());
    let reqs = seen.lock().map_err(|e| e.to_string())?.clone();
    assert!(reqs.iter().any(|r| r.contains("requestSyncToken=true")));
    Ok(())
}

#[tokio::test]
async fn icloud_pull_computes_avatar_hash_strips_weak_etag_and_maps_412_conflict()
-> Result<(), Box<dyn std::error::Error>> {
    let tiny = tiny_png_bytes(8, 8)?;
    let b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &tiny);
    let vcard = format!(
        "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:11111111-1111-4111-8111-111111111111\r\nFN:Photo User\r\nN:User;Photo;;;\r\nPHOTO;ENCODING=b;TYPE=PNG:{b64}\r\nEND:VCARD\r\n"
    );
    let xml = format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:" xmlns:card="urn:ietf:params:xml:ns:carddav">
  <d:response>
    <d:href>/book/photo.vcf</d:href>
    <d:propstat>
      <d:prop>
        <d:getetag>W/"weak-etag-1"</d:getetag>
        <card:address-data>{vcard}</card:address-data>
      </d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
</d:multistatus>"#
    );

    let (base_url, _seen) = spawn_mock_server(move |method, _path| {
        if method == "REPORT" {
            return (200, "application/xml".to_owned(), xml.clone(), Vec::new());
        }
        if method == "PUT" {
            return (
                412,
                "text/plain".to_owned(),
                "Precondition Failed".to_owned(),
                vec![("ETag".to_owned(), "W/\"new-etag\"".to_owned())],
            );
        }
        (404, "text/plain".to_owned(), String::new(), Vec::new())
    })
    .await?;

    let connector =
        ICloudConnector::new(&base_url).with_addressbook_url(&format!("{base_url}/book"));
    let creds = ProviderCredentials::AppPassword {
        apple_id: "user@example.com".to_owned(),
        app_password: "synthetic-app-password".to_owned(),
    };
    let pulled = connector.pull_addressbook(&creds).await?;
    assert_eq!(pulled.records.len(), 1);
    assert!(pulled.records[0].avatar_bytes.is_some());
    assert!(pulled.records[0].avatar_hash.is_some());

    let contact = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "Photo".to_owned(),
        last_name: "User".to_owned(),
        ..CanonicalContact::default()
    };
    let link = ProviderLink {
        provider: ProviderKind::ICloud,
        remote_id: "/book/photo.vcf".to_owned(),
        etag: Some("stale".to_owned()),
        last_synced_hash: None,
        last_synced_avatar_hash: None,
        last_pushed_photo_hash: None,
        last_pushed_at: None,
        raw_vcard: None,
        read_only: false,
        read_only_reason: None,
        metadata: BTreeMap::new(),
    };
    let pushed = connector
        .push_contact(&creds, &contact, Some(&link))
        .await?;
    assert!(pushed.conflict);
    Ok(())
}

#[tokio::test]
async fn m365_delta_deletions_url_encoding_and_all_phone_labels()
-> Result<(), Box<dyn std::error::Error>> {
    let contact = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "Graph".to_owned(),
        last_name: "User".to_owned(),
        birthday: Some("1985-03-22".to_owned()),
        phones: vec![
            PhoneEntry {
                label: "Mobile".to_owned(),
                number: "415-555-0101".to_owned(),
                country_code: None,
            },
            PhoneEntry {
                label: "Other".to_owned(),
                number: "415-555-0102".to_owned(),
                country_code: None,
            },
            PhoneEntry {
                label: "Main".to_owned(),
                number: "415-555-0103".to_owned(),
                country_code: None,
            },
        ],
        ..CanonicalContact::default()
    };
    let payload = contactscraft_sync::canonical_to_graph_payload(&contact, &[]);
    assert_eq!(payload["birthday"], "1985-03-22T00:00:00Z");
    assert_eq!(payload["businessPhones"].as_array().map(Vec::len), Some(2));

    let (base_url, seen) = spawn_mock_server(move |method, path| {
        if method == "GET" && path.contains("/me/contacts/delta") {
            return (
                200,
                "application/json".to_owned(),
                json!({
                    "value": [
                        { "id": "id+with/eq=", "@removed": { "reason": "deleted" } },
                        { "id": "keep-1", "givenName": "Keep", "surname": "Me", "birthday": "1985-03-22T00:00:00Z" }
                    ],
                    "@odata.deltaLink": "http://example.invalid/delta?token=abc"
                })
                .to_string(),
                Vec::new(),
            );
        }
        if method == "DELETE" {
            return (204, "text/plain".to_owned(), String::new(), Vec::new());
        }
        (404, "text/plain".to_owned(), String::new(), Vec::new())
    })
    .await?;

    let connector = M365Connector::new(&base_url);
    let pulled = connector
        .pull_contacts_with_token(&oauth_creds(), None)
        .await?;
    assert_eq!(pulled.deleted_remote_ids, vec!["id+with/eq="]);
    assert_eq!(
        pulled.next_sync_token.as_deref(),
        Some("http://example.invalid/delta?token=abc")
    );
    assert_eq!(pulled.records[0].birthday.as_deref(), Some("1985-03-22"));

    assert!(
        connector
            .delete_contact_remote(&oauth_creds(), "id+with/eq=")
            .await?
    );
    let reqs = seen.lock().map_err(|e| e.to_string())?.clone();
    assert!(
        reqs.iter()
            .any(|r| r.contains("DELETE /me/contacts/id%2Bwith%2Feq%3D"))
    );
    Ok(())
}

type PushedGroupsLog = Arc<Mutex<Vec<(String, Vec<String>)>>>;

struct GroupAndAvatarMock {
    pushed_groups: PushedGroupsLog,
}

impl ProviderClient for GroupAndAvatarMock {
    fn provider(&self) -> ProviderKind {
        ProviderKind::Google
    }

    fn pull<'a>(
        &'a self,
        _creds: &'a ProviderCredentials,
        _sync_token: Option<&'a str>,
    ) -> BoxFuture<'a, Result<PullResult, SyncError>> {
        Box::pin(async {
            Ok(PullResult {
                records: vec![RemoteContactRecord {
                    provider: Some(ProviderKind::Google),
                    remote_id: "people/g1".to_owned(),
                    etag: Some("e1".to_owned()),
                    first_name: "Group".to_owned(),
                    last_name: "Member".to_owned(),
                    avatar_bytes: Some(vec![1, 2, 3, 4]),
                    avatar_hash: Some("hash-avatar-1".to_owned()),
                    ..RemoteContactRecord::default()
                }],
                groups: vec![contactscraft_sync::RemoteGroupRecord {
                    remote_id: "contactGroups/team".to_owned(),
                    name: "Team".to_owned(),
                    member_remote_ids: vec!["people/g1".to_owned()],
                }],
                ..PullResult::default()
            })
        })
    }

    fn push<'a>(
        &'a self,
        _creds: &'a ProviderCredentials,
        _contact: &'a CanonicalContact,
        _existing_link: Option<&'a ProviderLink>,
        _existing_remote: &'a [RemoteContactRecord],
        _group_names: &'a [String],
    ) -> BoxFuture<'a, Result<PushResult, SyncError>> {
        Box::pin(async {
            Ok(PushResult {
                remote_id: "people/g1".to_owned(),
                etag: Some("e2".to_owned()),
                raw_vcard: None,
                conflict: false,
                synced_avatar_hash: None,
                skipped: false,
                skip_reason: None,
                metadata: BTreeMap::new(),
            })
        })
    }

    fn delete_contact<'a>(
        &'a self,
        _creds: &'a ProviderCredentials,
        _remote_id: &'a str,
    ) -> BoxFuture<'a, Result<bool, SyncError>> {
        Box::pin(async { Ok(true) })
    }

    fn push_group<'a>(
        &'a self,
        _creds: &'a ProviderCredentials,
        _group_id: &'a str,
        name: &'a str,
        existing_remote_id: Option<&'a str>,
        member_remote_ids: &'a [String],
    ) -> BoxFuture<'a, Result<Option<String>, SyncError>> {
        if let Ok(mut g) = self.pushed_groups.lock() {
            g.push((name.to_owned(), member_remote_ids.to_vec()));
        }
        let rid = existing_remote_id
            .map(str::to_owned)
            .unwrap_or_else(|| "contactGroups/created".to_owned());
        Box::pin(async move { Ok(Some(rid)) })
    }
}

#[tokio::test]
async fn hub_sync_reconciles_pulled_and_pushed_groups_and_avatars()
-> Result<(), Box<dyn std::error::Error>> {
    let pushed_groups = Arc::new(Mutex::new(Vec::new()));
    let client = Arc::new(GroupAndAvatarMock {
        pushed_groups: Arc::clone(&pushed_groups),
    });
    let mut state = HubState {
        accounts: vec![AccountConfig {
            id: "google-g".to_owned(),
            name: "Google G".to_owned(),
            provider: ProviderKind::Google,
            enabled: true,
            sync_direction: SyncDirection::TwoWay,
            auto_sync_minutes: 15,
            account_profile: AccountProfile::All,
            scoped_groups: Vec::new(),
            account_email: None,
            server_url: None,
            carddav_preset: None,
            last_error: None,
        }],
        ..HubState::default()
    };
    let mut connectors: HashMap<String, Arc<dyn ProviderClient>> = HashMap::new();
    connectors.insert("google-g".to_owned(), client);
    let mut creds = HashMap::new();
    creds.insert("google-g".to_owned(), oauth_creds());

    HubSyncEngine::new()
        .sync_with_connectors(
            &mut state,
            &connectors,
            &creds,
            SyncRunParams {
                provider_filter: None,
                force: false,
                now: Utc::now(),
            },
        )
        .await?;

    assert_eq!(state.groups.len(), 1);
    assert_eq!(state.groups[0].name, "Team");
    assert_eq!(state.groups[0].members.len(), 1);
    assert_eq!(state.contacts[0].groups, vec![state.groups[0].id]);
    assert_eq!(
        state.contacts[0].avatar_hash.as_deref(),
        Some("hash-avatar-1")
    );
    let pushed = pushed_groups.lock().map_err(|e| e.to_string())?.clone();
    assert_eq!(pushed.len(), 1);
    assert_eq!(pushed[0].0, "Team");
    assert_eq!(pushed[0].1, vec!["people/g1"]);
    Ok(())
}

#[tokio::test]
async fn google_batch_update_sends_resource_name_fetches_missing_etag_and_surfaces_error()
-> Result<(), Box<dyn std::error::Error>> {
    let captured_bodies: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_clone = Arc::clone(&captured_bodies);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let base = format!("http://127.0.0.1:{port}");

    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = vec![0u8; 65_536];
            let Ok(n) = sock.read(&mut buf).await else {
                continue;
            };
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let first_line = req.lines().next().unwrap_or("");
            let mut parts = first_line.split_whitespace();
            let method = parts.next().unwrap_or("");
            let path = parts.next().unwrap_or("");
            let body_str = req.split_once("\r\n\r\n").map_or("", |(_, b)| b);
            let (status, resp_body) = if method == "GET" && path.starts_with("/people/c42") {
                (
                    200,
                    json!({
                        "resourceName": "people/c42",
                        "metadata": { "sources": [{ "type": "CONTACT", "etag": "live-etag-42" }] }
                    })
                    .to_string(),
                )
            } else if method == "POST" && path == "/people:batchUpdateContacts" {
                if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(body_str)
                    && let Ok(mut g) = captured_clone.lock()
                {
                    g.push(parsed);
                }
                if body_str.contains("trigger-400") {
                    (
                        400,
                        json!({
                            "error": { "code": 400, "message": "person.etag is required" }
                        })
                        .to_string(),
                    )
                } else {
                    (
                        200,
                        json!({
                            "updateResult": {
                                "people/c42": {
                                    "person": {
                                        "metadata": { "sources": [{ "type": "CONTACT", "etag": "live-etag-43" }] }
                                    }
                                }
                            }
                        })
                        .to_string(),
                    )
                }
            } else {
                (404, "{}".to_owned())
            };
            let resp = format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                resp_body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
    });

    // 1. Payload sanitizer strips empty names and null subfields.
    let contact = CanonicalContact {
        company: Some("Northstar".to_owned()),
        title: None,
        addresses: vec![contactscraft_core::AddressEntry {
            label: "Home".to_owned(),
            street: None,
            city: Some("Seattle".to_owned()),
            state: None,
            zip: None,
            country: None,
            formatted: None,
        }],
        birthday: Some("2020-00-15".to_owned()),
        ..CanonicalContact::default()
    };
    let payload = contactscraft_sync::canonical_to_google_person_payload(&contact, None);
    assert!(payload.get("names").is_none());
    assert!(payload.get("birthdays").is_none());
    assert!(payload["organizations"][0].get("title").is_none());
    assert!(payload["addresses"][0].get("streetAddress").is_none());

    // 2. Push with missing ETag fetches live ETag and embeds resourceName in contacts map.
    let conn = GoogleConnector::new(&base).with_backoff_ms(vec![1]);
    let creds = oauth_creds();
    let link = ProviderLink {
        provider: ProviderKind::Google,
        remote_id: "people/c42".to_owned(),
        etag: None,
        last_synced_hash: None,
        last_synced_avatar_hash: None,
        last_pushed_photo_hash: None,
        last_pushed_at: None,
        raw_vcard: None,
        read_only: false,
        read_only_reason: None,
        metadata: BTreeMap::new(),
    };
    let pushed = conn.push(&creds, &contact, Some(&link), &[], &[]).await?;
    assert_eq!(pushed.remote_id, "people/c42");
    assert_eq!(pushed.etag.as_deref(), Some("live-etag-43"));

    let bodies = captured_bodies.lock().map_err(|e| e.to_string())?.clone();
    assert_eq!(bodies.len(), 1);
    let person = &bodies[0]["contacts"]["people/c42"];
    assert_eq!(person["resourceName"], json!("people/c42"));
    assert_eq!(person["etag"], json!("live-etag-42"));

    // 3. Non-2xx response includes Google's error.message detail.
    let Err(err) = conn
        .batch_update_contacts(
            &creds,
            &[(
                "people/err".to_owned(),
                json!({"names": [{"givenName": "trigger-400"}]}),
            )],
        )
        .await
    else {
        return Err("expected 400 error".into());
    };
    assert!(
        err.to_string().contains("person.etag is required"),
        "unexpected error string: {err}"
    );
    Ok(())
}

#[tokio::test]
async fn m365_payload_sanitization_delta_410_recovery_and_patch_retries()
-> Result<(), Box<dyn std::error::Error>> {
    // 1. Payload sanitization: >3 emails capped & deduped, invalid birthday omitted,
    //    empty/dup phones skipped, otherAddress mapped.
    let contact = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "Graph".to_owned(),
        last_name: "Sanitized".to_owned(),
        birthday: Some("1500-02-30".to_owned()),
        emails: vec![
            EmailEntry {
                label: "Work".to_owned(),
                email: "not-an-email".to_owned(),
            },
            EmailEntry {
                label: "Work".to_owned(),
                email: "a@example.com".to_owned(),
            },
            EmailEntry {
                label: "Work".to_owned(),
                email: "A@EXAMPLE.COM".to_owned(),
            },
            EmailEntry {
                label: "Home".to_owned(),
                email: "b@example.com".to_owned(),
            },
            EmailEntry {
                label: "Other".to_owned(),
                email: "c@example.com".to_owned(),
            },
            EmailEntry {
                label: "Other".to_owned(),
                email: "d@example.com".to_owned(),
            },
        ],
        phones: vec![
            PhoneEntry {
                label: "Mobile".to_owned(),
                number: "   ".to_owned(),
                country_code: None,
            },
            PhoneEntry {
                label: "Mobile".to_owned(),
                number: "415-555-0199".to_owned(),
                country_code: None,
            },
            PhoneEntry {
                label: "Cell".to_owned(),
                number: "415-555-0199".to_owned(),
                country_code: None,
            },
        ],
        addresses: vec![contactscraft_core::AddressEntry {
            label: "Other".to_owned(),
            street: Some("99 Market St".to_owned()),
            city: Some("SF".to_owned()),
            state: None,
            zip: None,
            country: None,
            formatted: None,
        }],
        avatar_bytes: Some(tiny_png_bytes(8, 8)?),
        avatar_hash: Some("av-hash-m365".to_owned()),
        ..CanonicalContact::default()
    };
    let payload = contactscraft_sync::canonical_to_graph_payload(&contact, &[]);
    assert_eq!(payload["emailAddresses"].as_array().map(Vec::len), Some(3));
    assert!(payload.get("birthday").is_none());
    assert_eq!(payload["mobilePhone"], "+14155550199");
    assert_eq!(payload["otherAddress"]["street"], "99 Market St");
    assert!(payload["otherAddress"].get("state").is_none());

    // 2. Delta 410 recovery, PATCH 404 -> POST fallback, PATCH 412 -> GET etag + retry,
    //    and non-fatal photo upload failure.
    let patch_412_hits = Arc::new(Mutex::new(0usize));
    let patch_412_clone = Arc::clone(&patch_412_hits);
    let (base_url, seen) = spawn_mock_server(move |method, path| {
        if method == "GET" && path.contains("expired-delta") {
            return (
                410,
                "application/json".to_owned(),
                json!({ "error": { "code": "SyncStateNotFound" } }).to_string(),
                Vec::new(),
            );
        }
        if method == "GET" && path.contains("/me/contacts/delta") {
            return (
                200,
                "application/json".to_owned(),
                json!({
                    "value": [{ "id": "ok-1", "displayName": "Ada Lovelace" }],
                    "@odata.deltaLink": "http://example.invalid/new-delta"
                })
                .to_string(),
                Vec::new(),
            );
        }
        if method == "PATCH" && path.ends_with("/missing-404") {
            return (
                404,
                "application/json".to_owned(),
                "{}".to_owned(),
                Vec::new(),
            );
        }
        if method == "POST" && path == "/me/contacts" {
            return (
                201,
                "application/json".to_owned(),
                json!({ "id": "created-after-404", "@odata.etag": "ck-new" }).to_string(),
                Vec::new(),
            );
        }
        if method == "GET" && path.contains("/stale-412") {
            return (
                200,
                "application/json".to_owned(),
                json!({ "id": "stale-412", "@odata.etag": "fresh-etag-412" }).to_string(),
                Vec::new(),
            );
        }
        if method == "PATCH" && path.ends_with("/stale-412") {
            let mut n = patch_412_clone.lock().unwrap_or_else(|e| e.into_inner());
            *n += 1;
            if *n == 1 {
                return (
                    412,
                    "application/json".to_owned(),
                    "{}".to_owned(),
                    Vec::new(),
                );
            }
            return (
                200,
                "application/json".to_owned(),
                json!({ "id": "stale-412", "changeKey": "ck-after-retry" }).to_string(),
                Vec::new(),
            );
        }
        if method == "PUT" && path.contains("/photo/$value") {
            return (
                500,
                "application/json".to_owned(),
                json!({ "error": { "message": "photo backend down" } }).to_string(),
                Vec::new(),
            );
        }
        (
            404,
            "application/json".to_owned(),
            "{}".to_owned(),
            Vec::new(),
        )
    })
    .await?;

    let connector = M365Connector::new(&base_url);
    let creds = oauth_creds();

    let pulled = connector
        .pull_contacts_with_token(&creds, Some(&format!("{base_url}/expired-delta")))
        .await?;
    assert_eq!(pulled.records.len(), 1);
    assert_eq!(pulled.records[0].first_name, "Ada");
    assert_eq!(pulled.records[0].last_name, "Lovelace");
    assert_eq!(
        pulled.next_sync_token.as_deref(),
        Some("http://example.invalid/new-delta")
    );

    let link_404 = ProviderLink {
        provider: ProviderKind::M365,
        remote_id: "missing-404".to_owned(),
        etag: Some("old".to_owned()),
        last_synced_hash: None,
        last_synced_avatar_hash: None,
        last_pushed_photo_hash: None,
        last_pushed_at: None,
        raw_vcard: None,
        read_only: false,
        read_only_reason: None,
        metadata: BTreeMap::new(),
    };
    let pushed_404 = connector
        .push_contact(&creds, &contact, Some(&link_404), &[], &[])
        .await?;
    assert_eq!(pushed_404.remote_id, "created-after-404");
    assert!(pushed_404.synced_avatar_hash.is_none());

    let link_412 = ProviderLink {
        provider: ProviderKind::M365,
        remote_id: "stale-412".to_owned(),
        etag: Some("stale".to_owned()),
        last_synced_hash: None,
        last_synced_avatar_hash: None,
        last_pushed_photo_hash: None,
        last_pushed_at: None,
        raw_vcard: None,
        read_only: false,
        read_only_reason: None,
        metadata: BTreeMap::new(),
    };
    let pushed_412 = connector
        .push_contact(&creds, &contact, Some(&link_412), &[], &[])
        .await?;
    assert_eq!(pushed_412.remote_id, "stale-412");
    assert!(!pushed_412.conflict);
    let reqs = seen.lock().map_err(|e| e.to_string())?.clone();
    assert!(
        reqs.iter()
            .any(|r| r.contains("GET /me/contacts/stale-412"))
    );
    Ok(())
}

#[tokio::test]
async fn hub_sync_multi_provider_push_hash_isolation_profile_stamp_metadata_merge_and_guards()
-> Result<(), Box<dyn std::error::Error>> {
    // 1. groups and pinned are excluded from compute_contact_content_hash.
    let c_a = CanonicalContact {
        first_name: "Hash".to_owned(),
        last_name: "Check".to_owned(),
        pinned: false,
        groups: Vec::new(),
        ..CanonicalContact::default()
    };
    let c_b = CanonicalContact {
        pinned: true,
        groups: vec![Uuid::new_v4()],
        ..c_a.clone()
    };
    assert_eq!(
        contactscraft_core::compute_contact_content_hash(&c_a),
        contactscraft_core::compute_contact_content_hash(&c_b)
    );

    // 2. Adding a 2nd provider automatically pushes unlinked in-scope contact, stamps Work
    //    profile on pulled contact, merges ProviderLink metadata on push, and skips tombstoned groups.
    let tomb_group_rid = "contactGroups/deleted-team".to_owned();
    struct PullWithGroupAndExisting {
        tomb_group_rid: String,
    }
    impl ProviderClient for PullWithGroupAndExisting {
        fn provider(&self) -> ProviderKind {
            ProviderKind::Google
        }
        fn pull<'a>(
            &'a self,
            _creds: &'a ProviderCredentials,
            _sync_token: Option<&'a str>,
        ) -> BoxFuture<'a, Result<PullResult, SyncError>> {
            let rid = self.tomb_group_rid.clone();
            Box::pin(async move {
                Ok(PullResult {
                    records: vec![RemoteContactRecord {
                        provider: Some(ProviderKind::Google),
                        remote_id: "people/work-1".to_owned(),
                        etag: Some("e-w1".to_owned()),
                        first_name: "Work".to_owned(),
                        last_name: "Lead".to_owned(),
                        ..RemoteContactRecord::default()
                    }],
                    groups: vec![contactscraft_sync::RemoteGroupRecord {
                        remote_id: rid,
                        name: "Deleted Team".to_owned(),
                        member_remote_ids: Vec::new(),
                    }],
                    ..PullResult::default()
                })
            })
        }
        fn push<'a>(
            &'a self,
            _creds: &'a ProviderCredentials,
            _contact: &'a CanonicalContact,
            existing_link: Option<&'a ProviderLink>,
            _existing_remote: &'a [RemoteContactRecord],
            _group_names: &'a [String],
        ) -> BoxFuture<'a, Result<PushResult, SyncError>> {
            let rid = existing_link
                .map(|l| l.remote_id.clone())
                .unwrap_or_else(|| "people/pushed-new".to_owned());
            Box::pin(async move {
                Ok(PushResult {
                    remote_id: rid,
                    etag: Some("e-after-push".to_owned()),
                    raw_vcard: None,
                    conflict: false,
                    synced_avatar_hash: None,
                    skipped: false,
                    skip_reason: None,
                    metadata: BTreeMap::new(),
                })
            })
        }
        fn delete_contact<'a>(
            &'a self,
            _creds: &'a ProviderCredentials,
            _remote_id: &'a str,
        ) -> BoxFuture<'a, Result<bool, SyncError>> {
            Box::pin(async { Ok(true) })
        }
    }

    let mut existing_meta = BTreeMap::new();
    existing_meta.insert("container_id".to_owned(), "primary-box".to_owned());
    let mut existing_links = BTreeMap::new();
    existing_links.insert(
        "google-work".to_owned(),
        ProviderLink {
            provider: ProviderKind::Google,
            remote_id: "people/meta-keep".to_owned(),
            etag: Some("old-e".to_owned()),
            last_synced_hash: None,
            last_synced_avatar_hash: None,
            last_pushed_photo_hash: None,
            last_pushed_at: None,
            raw_vcard: None,
            read_only: false,
            read_only_reason: None,
            metadata: existing_meta,
        },
    );
    let mut dg_ids = BTreeMap::new();
    dg_ids.insert("google-work".to_owned(), tomb_group_rid.clone());

    let mut state = HubState {
        accounts: vec![AccountConfig {
            id: "google-work".to_owned(),
            name: "Google Work".to_owned(),
            provider: ProviderKind::Google,
            enabled: true,
            sync_direction: SyncDirection::TwoWay,
            auto_sync_minutes: 15,
            account_profile: AccountProfile::Work,
            scoped_groups: Vec::new(),
            account_email: None,
            server_url: None,
            carddav_preset: None,
            last_error: None,
        }],
        contacts: vec![
            CanonicalContact {
                id: Uuid::new_v4(),
                first_name: "Unlinked".to_owned(),
                last_name: "WorkContact".to_owned(),
                profile: contactscraft_core::ContactProfile::Work,
                ..CanonicalContact::default()
            },
            CanonicalContact {
                id: Uuid::new_v4(),
                first_name: "Meta".to_owned(),
                last_name: "Keep".to_owned(),
                profile: contactscraft_core::ContactProfile::Work,
                links: existing_links,
                dirty_providers: vec!["google-work".to_owned()],
                ..CanonicalContact::default()
            },
        ],
        deleted_groups: vec![contactscraft_core::DeletedGroupTombstone {
            group_id: Uuid::new_v4().to_string(),
            name: "Deleted Team".to_owned(),
            origin: contactscraft_core::GroupOrigin::Sync,
            provider: contactscraft_core::GroupProviderKind::Google,
            remote_ids: dg_ids,
            deleted_provider_ids: BTreeMap::new(),
            deleted_at: Utc::now(),
        }],
        ..HubState::default()
    };

    let mut connectors: HashMap<String, Arc<dyn ProviderClient>> = HashMap::new();
    connectors.insert(
        "google-work".to_owned(),
        Arc::new(PullWithGroupAndExisting { tomb_group_rid }),
    );
    let mut creds = HashMap::new();
    creds.insert("google-work".to_owned(), oauth_creds());

    let report = HubSyncEngine::new()
        .sync_with_connectors(
            &mut state,
            &connectors,
            &creds,
            SyncRunParams {
                provider_filter: None,
                force: false,
                now: Utc::now(),
            },
        )
        .await?;
    assert_eq!(report.pushed, 2);
    assert!(
        state.groups.is_empty(),
        "tombstoned group must not resurrect"
    );

    let pulled_work = state
        .contacts
        .iter()
        .find(|c| c.first_name == "Work")
        .ok_or("missing pulled work contact")?;
    assert_eq!(
        pulled_work.profile,
        contactscraft_core::ContactProfile::Work
    );

    let meta_keep = state
        .contacts
        .iter()
        .find(|c| c.first_name == "Meta")
        .ok_or("missing meta contact")?;
    assert_eq!(
        meta_keep.links["google-work"]
            .metadata
            .get("container_id")
            .map(String::as_str),
        Some("primary-box")
    );

    // 3. Outbound mass-deletion guard blocks BEFORE calling delete_contact.
    let del_calls = Arc::new(Mutex::new(Vec::new()));
    let guard_client = Arc::new(FlexibleMockClient {
        provider: ProviderKind::Google,
        pull_records: Vec::new(),
        push_response: PushResult {
            remote_id: "unused".to_owned(),
            etag: None,
            raw_vcard: None,
            conflict: false,
            synced_avatar_hash: None,
            skipped: false,
            skip_reason: None,
            metadata: BTreeMap::new(),
        },
        delete_response: true,
        pushes: Arc::new(Mutex::new(Vec::new())),
        deletes: Arc::clone(&del_calls),
    });
    let tombstones = (0..26)
        .map(|i| {
            let mut provider_ids = BTreeMap::new();
            provider_ids.insert("google-work".to_owned(), format!("people/del-{i}"));
            contactscraft_core::DeletedContactTombstone {
                contact_id: Uuid::new_v4().to_string(),
                display_name: None,
                first_name: None,
                last_name: None,
                company: None,
                emails: Vec::new(),
                phones: Vec::new(),
                provider_ids,
                links: BTreeMap::new(),
                deleted_provider_ids: BTreeMap::new(),
                deleted_at: Utc::now(),
                snapshot: None,
            }
        })
        .collect();
    let mut guard_state = HubState {
        accounts: vec![AccountConfig {
            id: "google-work".to_owned(),
            name: "Google Work".to_owned(),
            provider: ProviderKind::Google,
            enabled: true,
            sync_direction: SyncDirection::TwoWay,
            auto_sync_minutes: 15,
            account_profile: AccountProfile::All,
            scoped_groups: Vec::new(),
            account_email: None,
            server_url: None,
            carddav_preset: None,
            last_error: None,
        }],
        deleted_contacts: tombstones,
        ..HubState::default()
    };
    let mut guard_conns: HashMap<String, Arc<dyn ProviderClient>> = HashMap::new();
    guard_conns.insert("google-work".to_owned(), guard_client);
    let Err(err) = HubSyncEngine::new()
        .sync_with_connectors(
            &mut guard_state,
            &guard_conns,
            &creds,
            SyncRunParams {
                provider_filter: None,
                force: false,
                now: Utc::now(),
            },
        )
        .await
    else {
        return Err("expected MassDeletionBlocked".into());
    };
    assert!(matches!(err, SyncError::MassDeletionBlocked { .. }));
    assert!(del_calls.lock().map_err(|e| e.to_string())?.is_empty());
    Ok(())
}

#[tokio::test]
async fn icloud_weak_etag_group_bare_uid_cached_discovery_and_410_sync_token_recovery()
-> Result<(), Box<dyn std::error::Error>> {
    // 1. Weak W/ ETag stripped and 404 hrefs + sync-token parsed.
    let ms_xml = r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:" xmlns:card="urn:ietf:params:xml:ns:carddav">
  <d:response>
    <d:href>/book/live.vcf</d:href>
    <d:propstat>
      <d:prop>
        <d:getetag>W/"weak-99"</d:getetag>
        <card:address-data>BEGIN:VCARD
VERSION:3.0
UID:22222222-2222-4222-8222-222222222222
FN:Live Card
N:Card;Live;;;
END:VCARD</card:address-data>
      </d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
  <d:response>
    <d:href>/book/gone.vcf</d:href>
    <d:status>HTTP/1.1 404 Not Found</d:status>
  </d:response>
  <d:sync-token>https://sync.example/tok-2</d:sync-token>
</d:multistatus>"#;
    let parsed_ms = contactscraft_vcard::parse_carddav_multistatus_full(ms_xml.as_bytes())?;
    assert_eq!(parsed_ms.resources.len(), 1);
    assert_eq!(parsed_ms.resources[0].etag.as_deref(), Some("weak-99"));
    assert_eq!(parsed_ms.deleted_hrefs, vec!["/book/gone.vcf"]);
    assert_eq!(
        parsed_ms.sync_token.as_deref(),
        Some("https://sync.example/tok-2")
    );

    // 2. serialize_group_vcard strips full URL / .vcf into bare urn:uuid:<uid>.
    let grp_vcard = contactscraft_vcard::serialize_group_vcard(
        "https://p1.example/book/grp-1.vcf",
        "Core Team",
        &["https://p1.example/book/11111111-1111-4111-8111-111111111111.vcf".to_owned()],
    );
    assert!(grp_vcard.contains("UID:grp-1"));
    assert!(
        grp_vcard
            .contains("X-ADDRESSBOOKSERVER-MEMBER:urn:uuid:11111111-1111-4111-8111-111111111111")
    );
    assert!(!grp_vcard.contains("urn:uuid:https://"));

    // 3. Cached discovery + 410 sync-collection fallback to full addressbook-query.
    let propfind_count = Arc::new(Mutex::new(0usize));
    let pf_clone = Arc::clone(&propfind_count);
    let report_count = Arc::new(Mutex::new(0usize));
    let rp_clone = Arc::clone(&report_count);
    let full_xml = ms_xml.to_owned();
    let (base_url, _seen) = spawn_mock_server(move |method, path| {
        if method == "PROPFIND" {
            let mut n = pf_clone.lock().unwrap_or_else(|e| e.into_inner());
            *n += 1;
            if path == "/" {
                return (
                    207,
                    "application/xml".to_owned(),
                    r#"<d:multistatus xmlns:d="DAV:"><d:response><d:href>/</d:href><d:propstat><d:prop><d:current-user-principal><d:href>/principal/</d:href></d:current-user-principal></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#.to_owned(),
                    Vec::new(),
                );
            }
            if path == "/principal/" {
                return (
                    207,
                    "application/xml".to_owned(),
                    r#"<d:multistatus xmlns:d="DAV:" xmlns:card="urn:ietf:params:xml:ns:carddav"><d:response><d:href>/principal/</d:href><d:propstat><d:prop><card:addressbook-home-set><d:href>/home/</d:href></card:addressbook-home-set></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#.to_owned(),
                    Vec::new(),
                );
            }
            return (
                207,
                "application/xml".to_owned(),
                r#"<d:multistatus xmlns:d="DAV:" xmlns:card="urn:ietf:params:xml:ns:carddav"><d:response><d:href>/home/card/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/><card:addressbook/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#.to_owned(),
                Vec::new(),
            );
        }
        if method == "REPORT" {
            let mut n = rp_clone.lock().unwrap_or_else(|e| e.into_inner());
            *n += 1;
            if *n == 1 {
                return (410, "application/xml".to_owned(), String::new(), Vec::new());
            }
            return (207, "application/xml".to_owned(), full_xml.clone(), Vec::new());
        }
        (404, "text/plain".to_owned(), String::new(), Vec::new())
    })
    .await?;

    let connector = ICloudConnector::new(&base_url);
    let creds = ProviderCredentials::AppPassword {
        apple_id: "user@example.com".to_owned(),
        app_password: "synthetic-app-password".to_owned(),
    };
    let pull1 = connector
        .pull_addressbook_with_token(&creds, Some("expired-tok"))
        .await?;
    assert_eq!(pull1.records.len(), 1);
    assert_eq!(pull1.deleted_remote_ids, vec!["/book/gone.vcf"]);
    assert_eq!(
        pull1.next_sync_token.as_deref(),
        Some("https://sync.example/tok-2")
    );
    let pull2 = connector
        .pull_addressbook_with_token(&creds, Some("https://sync.example/tok-2"))
        .await?;
    assert_eq!(pull2.records.len(), 1);
    assert_eq!(
        *propfind_count.lock().map_err(|e| e.to_string())?,
        3,
        "discovery PROPFIND chain should run only once and be cached"
    );
    Ok(())
}

#[tokio::test]
async fn provider_filter_preserves_other_dirty_flags_and_pulled_contact_pushes_to_peer_account()
-> Result<(), Box<dyn std::error::Error>> {
    let g_pushes = Arc::new(Mutex::new(Vec::new()));
    let m_pushes = Arc::new(Mutex::new(Vec::new()));

    let google_client = Arc::new(FlexibleMockClient {
        provider: ProviderKind::Google,
        pull_records: vec![RemoteContactRecord {
            provider: Some(ProviderKind::Google),
            remote_id: "people/from-google".to_owned(),
            etag: Some("etag-g1".to_owned()),
            first_name: "Cross".to_owned(),
            last_name: "Provider".to_owned(),
            emails: vec![EmailEntry {
                label: "Work".to_owned(),
                email: "cross@example.org".to_owned(),
            }],
            ..RemoteContactRecord::default()
        }],
        push_response: PushResult {
            remote_id: "people/pushed-pending".to_owned(),
            etag: Some("etag-g2".to_owned()),
            raw_vcard: None,
            conflict: false,
            synced_avatar_hash: None,
            skipped: false,
            skip_reason: None,
            metadata: BTreeMap::new(),
        },
        delete_response: true,
        pushes: Arc::clone(&g_pushes),
        deletes: Arc::new(Mutex::new(Vec::new())),
    });

    let m365_client = Arc::new(FlexibleMockClient {
        provider: ProviderKind::M365,
        pull_records: Vec::new(),
        push_response: PushResult {
            remote_id: "m365-created-1".to_owned(),
            etag: Some("etag-m1".to_owned()),
            raw_vcard: None,
            conflict: false,
            synced_avatar_hash: None,
            skipped: false,
            skip_reason: None,
            metadata: BTreeMap::new(),
        },
        delete_response: true,
        pushes: Arc::clone(&m_pushes),
        deletes: Arc::new(Mutex::new(Vec::new())),
    });

    let mut tomb_provider_ids = BTreeMap::new();
    tomb_provider_ids.insert("m365-work".to_owned(), "m365-old-del".to_owned());

    let mut state = HubState {
        accounts: vec![
            AccountConfig {
                id: "google-main".to_owned(),
                name: "Google Main".to_owned(),
                provider: ProviderKind::Google,
                enabled: true,
                sync_direction: SyncDirection::TwoWay,
                auto_sync_minutes: 15,
                account_profile: AccountProfile::All,
                scoped_groups: Vec::new(),
                account_email: None,
                server_url: None,
                carddav_preset: None,
                last_error: None,
            },
            AccountConfig {
                id: "m365-work".to_owned(),
                name: "M365 Work".to_owned(),
                provider: ProviderKind::M365,
                enabled: true,
                sync_direction: SyncDirection::TwoWay,
                auto_sync_minutes: 15,
                account_profile: AccountProfile::All,
                scoped_groups: Vec::new(),
                account_email: None,
                server_url: None,
                carddav_preset: None,
                last_error: None,
            },
        ],
        contacts: vec![CanonicalContact {
            id: Uuid::new_v4(),
            first_name: "Pending".to_owned(),
            last_name: "Other".to_owned(),
            dirty_providers: vec!["m365-work".to_owned()],
            ..CanonicalContact::default()
        }],
        deleted_contacts: vec![contactscraft_core::DeletedContactTombstone {
            contact_id: Uuid::new_v4().to_string(),
            display_name: Some("Deleted M365".to_owned()),
            first_name: Some("Deleted".to_owned()),
            last_name: Some("M365".to_owned()),
            company: None,
            emails: Vec::new(),
            phones: Vec::new(),
            provider_ids: tomb_provider_ids,
            links: BTreeMap::new(),
            deleted_provider_ids: BTreeMap::new(),
            deleted_at: Utc::now(),
            snapshot: None,
        }],
        ..HubState::default()
    };

    let mut connectors: HashMap<String, Arc<dyn ProviderClient>> = HashMap::new();
    connectors.insert("google-main".to_owned(), google_client);
    connectors.insert("m365-work".to_owned(), m365_client);
    let mut creds = HashMap::new();
    creds.insert("google-main".to_owned(), oauth_creds());
    creds.insert("m365-work".to_owned(), oauth_creds());

    let engine = HubSyncEngine::new();

    // 1. Filtered sync on google-main must preserve m365-work dirty flag & 90-day tombstone.
    engine
        .sync_with_connectors(
            &mut state,
            &connectors,
            &creds,
            SyncRunParams {
                provider_filter: Some("google-main"),
                force: false,
                now: Utc::now(),
            },
        )
        .await?;
    let pending_other = state
        .contacts
        .iter()
        .find(|c| c.first_name == "Pending")
        .ok_or("missing Pending Other contact")?;
    assert!(
        pending_other
            .dirty_providers
            .iter()
            .any(|p| p == "m365-work")
    );
    assert_eq!(state.deleted_contacts.len(), 1);
    assert!(
        state.deleted_contacts[0]
            .provider_ids
            .contains_key("m365-work")
    );
    assert!(m_pushes.lock().map_err(|e| e.to_string())?.is_empty());

    // 2. Unfiltered sync automatically pushes the Google-pulled contact to m365-work.
    engine
        .sync_with_connectors(
            &mut state,
            &connectors,
            &creds,
            SyncRunParams {
                provider_filter: None,
                force: false,
                now: Utc::now(),
            },
        )
        .await?;
    let m365_sent = m_pushes.lock().map_err(|e| e.to_string())?.clone();
    assert!(
        m365_sent.iter().any(|name| name == "Cross"),
        "expected Google-pulled contact to be pushed to peer M365 account, got: {m365_sent:?}"
    );
    assert!(
        m365_sent.iter().any(|name| name == "Pending"),
        "expected pending M365 contact to be pushed on unfiltered sync, got: {m365_sent:?}"
    );
    Ok(())
}

#[tokio::test]
async fn oauth_localhost_redirect_uri_and_error_description()
-> Result<(), Box<dyn std::error::Error>> {
    let listener = LoopbackOAuthListener::bind_localhost().await?;
    let redirect = listener.redirect_uri().to_owned();
    assert!(
        redirect.starts_with("http://localhost:") && redirect.ends_with("/callback"),
        "unexpected redirect_uri: {redirect}"
    );
    let port = url::Url::parse(&redirect)?
        .port()
        .ok_or("missing localhost loopback port")?;

    let sender = tokio::spawn(async move {
        let client = reqwest::Client::new();
        let _ = client
            .get(format!(
                "http://127.0.0.1:{port}/callback?error=invalid_request&error_description=redirect+uri+mismatch"
            ))
            .send()
            .await;
    });

    let Err(err) = listener
        .wait_for_code("csrf-state", Duration::from_secs(5))
        .await
    else {
        return Err("expected OAuth error".into());
    };
    sender.await?;
    let msg = err.to_string();
    assert!(
        msg.contains("invalid_request") && msg.contains("redirect uri mismatch"),
        "expected error_description in message, got: {msg}"
    );
    Ok(())
}

#[tokio::test]
async fn oauth_localhost_root_redirect_uri_accepts_root_callback()
-> Result<(), Box<dyn std::error::Error>> {
    let listener = LoopbackOAuthListener::bind_localhost_root().await?;
    let redirect = listener.redirect_uri().to_owned();
    assert!(
        redirect.starts_with("http://localhost:") && !redirect.contains("/callback"),
        "expected bare http://localhost:<port> for M365, got: {redirect}"
    );
    let port = url::Url::parse(&redirect)?
        .port()
        .ok_or("missing localhost loopback port")?;

    let sender = tokio::spawn(async move {
        let client = reqwest::Client::new();
        let _ = client
            .get(format!("http://127.0.0.1:{port}/favicon.ico"))
            .send()
            .await;
        let _ = client
            .get(format!(
                "http://127.0.0.1:{port}/?code=m365-auth-code&state=m365-state"
            ))
            .send()
            .await;
    });

    let code = listener
        .wait_for_code("m365-state", Duration::from_secs(5))
        .await?;
    sender.await?;
    assert_eq!(code, "m365-auth-code");
    Ok(())
}

#[test]
fn google_person_etag_and_sanitize_contact_metadata() -> Result<(), Box<dyn std::error::Error>> {
    let with_top_level = json!({
        "etag": "top-etag-1",
        "metadata": {
            "sources": [
                { "type": "PROFILE", "etag": "profile-wrong" },
                { "type": "DOMAIN_PROFILE", "etag": "domain-wrong" },
                { "type": "CONTACT", "etag": "contact-etag-1", "id": "c1" }
            ]
        }
    });
    assert_eq!(
        extract_google_person_etag(&with_top_level).as_deref(),
        Some("top-etag-1")
    );
    let sanitized =
        sanitize_google_contact_metadata(&with_top_level).ok_or("expected CONTACT metadata")?;
    let sources = sanitized
        .get("sources")
        .and_then(serde_json::Value::as_array)
        .ok_or("expected sources array")?;
    assert_eq!(sources.len(), 1);
    assert_eq!(
        sources[0].get("type").and_then(serde_json::Value::as_str),
        Some("CONTACT")
    );

    let fallback_only = json!({
        "metadata": {
            "sources": [
                { "type": "PROFILE", "etag": "profile-wrong" },
                { "type": "CONTACT", "etag": "contact-fallback" }
            ]
        }
    });
    assert_eq!(
        extract_google_person_etag(&fallback_only).as_deref(),
        Some("contact-fallback")
    );
    Ok(())
}

#[tokio::test]
async fn google_push_batch_batches_and_recovers_from_stale_etag()
-> Result<(), Box<dyn std::error::Error>> {
    let calls: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let update_bodies: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
    let update_attempts: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
    let calls_c = Arc::clone(&calls);
    let bodies_c = Arc::clone(&update_bodies);
    let attempts_c = Arc::clone(&update_attempts);

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let base = format!("http://127.0.0.1:{port}");

    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = vec![0u8; 65_536];
            let Ok(n) = sock.read(&mut buf).await else {
                continue;
            };
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let first = req.lines().next().unwrap_or("");
            let mut parts = first.split_whitespace();
            let method = parts.next().unwrap_or("");
            let path = parts.next().unwrap_or("");
            let body_str = req.split_once("\r\n\r\n").map_or("", |(_, b)| b);
            if let Ok(mut g) = calls_c.lock() {
                g.push(format!("{method} {path}"));
            }

            let (status, resp_body) = if method == "GET" && path.starts_with("/people:batchGet") {
                (
                    200,
                    json!({
                        "responses": [{
                            "requestedResourceName": "people/u1",
                            "person": {
                                "resourceName": "people/u1",
                                "etag": "same-etag",
                                "metadata": {
                                    "sources": [
                                        { "type": "PROFILE", "etag": "profile-bad" },
                                        { "type": "CONTACT", "etag": "contact-fresh-1", "id": "u1" }
                                    ]
                                }
                            }
                        }]
                    })
                    .to_string(),
                )
            } else if method == "POST" && path == "/people:batchUpdateContacts" {
                if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(body_str)
                    && let Ok(mut g) = bodies_c.lock()
                {
                    g.push(parsed);
                }
                let attempt = attempts_c
                    .lock()
                    .map(|mut a| {
                        *a += 1;
                        *a
                    })
                    .unwrap_or(1);
                if attempt == 1 {
                    (
                        400,
                        json!({
                            "error": {
                                "code": 400,
                                "status": "FAILED_PRECONDITION",
                                "message": "person.metadata.sources.etag is different than the current etag"
                            }
                        })
                        .to_string(),
                    )
                } else {
                    (
                        200,
                        json!({
                            "updateResult": {
                                "people/u1": {
                                    "person": {
                                        "resourceName": "people/u1",
                                        "etag": "etag-after-update",
                                        "metadata": {
                                            "sources": [{ "type": "CONTACT", "etag": "contact-after-update", "id": "u1" }]
                                        }
                                    }
                                }
                            }
                        })
                        .to_string(),
                    )
                }
            } else if method == "POST" && path == "/people:batchCreateContacts" {
                (
                    200,
                    json!({
                        "createdPeople": [
                            { "person": { "resourceName": "people/n1", "etag": "etag-n1" } },
                            { "person": { "resourceName": "people/n2", "etag": "etag-n2" } }
                        ]
                    })
                    .to_string(),
                )
            } else if method == "PATCH" && path.ends_with(":updateContactPhoto") {
                (
                    429,
                    json!({ "error": { "message": "quota exceeded" } }).to_string(),
                )
            } else {
                (404, "{}".to_owned())
            };
            let resp = format!(
                "HTTP/1.1 {status} Status\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                resp_body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
    });

    let connector = GoogleConnector::new(&base).with_backoff_ms(vec![]);
    let creds = ProviderCredentials::OAuth2 {
        client_id: "cid".to_owned(),
        client_secret: None,
        tenant_id: None,
        access_token: "tok".to_owned(),
        refresh_token: None,
        expires_at: None,
        email: None,
    };
    let existing_contact = CanonicalContact {
        first_name: "Ada".to_owned(),
        last_name: "Example".to_owned(),
        avatar_bytes: Some(tiny_png_bytes(4, 4)?),
        avatar_hash: Some("hash-1".to_owned()),
        ..CanonicalContact::default()
    };
    let existing_link = ProviderLink {
        provider: ProviderKind::Google,
        remote_id: "people/u1".to_owned(),
        etag: Some("same-etag".to_owned()),
        last_synced_hash: None,
        last_synced_avatar_hash: None,
        last_pushed_photo_hash: None,
        last_pushed_at: None,
        raw_vcard: None,
        read_only: false,
        read_only_reason: None,
        metadata: BTreeMap::new(),
    };
    let new_one = CanonicalContact {
        first_name: "Grace".to_owned(),
        last_name: "Example".to_owned(),
        ..CanonicalContact::default()
    };
    let new_two = CanonicalContact {
        first_name: "Linus".to_owned(),
        last_name: "Example".to_owned(),
        ..CanonicalContact::default()
    };
    let empty_groups: Vec<String> = Vec::new();
    let items = vec![
        PushBatchItem {
            contact: &existing_contact,
            existing_link: Some(&existing_link),
            group_names: &empty_groups,
        },
        PushBatchItem {
            contact: &new_one,
            existing_link: None,
            group_names: &empty_groups,
        },
        PushBatchItem {
            contact: &new_two,
            existing_link: None,
            group_names: &empty_groups,
        },
    ];

    let results = connector.push_batch(&creds, &items, &[]).await;
    assert_eq!(results.len(), 3);
    let r0 = results[0].as_ref().map_err(|e| e.to_string())?;
    assert_eq!(r0.remote_id, "people/u1");
    assert_eq!(r0.etag.as_deref(), Some("etag-after-update"));
    assert!(r0.metadata.contains_key("google_contact_metadata"));
    assert!(r0.synced_avatar_hash.is_none());
    assert_eq!(
        results[1].as_ref().map_err(|e| e.to_string())?.remote_id,
        "people/n1"
    );
    assert_eq!(
        results[2].as_ref().map_err(|e| e.to_string())?.remote_id,
        "people/n2"
    );

    let recorded_calls = calls.lock().map_err(|e| e.to_string())?.clone();
    assert!(
        recorded_calls
            .iter()
            .any(|c| c.starts_with("GET /people:batchGet"))
    );
    assert_eq!(
        recorded_calls
            .iter()
            .filter(|c| *c == "POST /people:batchCreateContacts")
            .count(),
        1
    );
    let bodies = update_bodies.lock().map_err(|e| e.to_string())?.clone();
    assert_eq!(bodies.len(), 2);
    let retry_sources = bodies[1]["contacts"]["people/u1"]["metadata"]["sources"]
        .as_array()
        .ok_or("expected retry CONTACT sources")?;
    assert_eq!(retry_sources.len(), 1);
    assert_eq!(retry_sources[0]["etag"].as_str(), Some("contact-fresh-1"));
    Ok(())
}

#[tokio::test]
async fn oauth_exchange_rejects_google_token_missing_contacts_scope()
-> Result<(), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let token_url = format!("http://127.0.0.1:{port}/token");

    tokio::spawn(async move {
        if let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let body = json!({
                "access_token": "tok-123",
                "expires_in": 3600,
                "scope": "openid email"
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
    });

    let client = reqwest::Client::new();
    let err = exchange_oauth_code(
        &client,
        TokenExchangeParams {
            token_url: &token_url,
            client_id: "cid",
            client_secret: None,
            tenant_id: None,
            code: "code-1",
            verifier: "ver-1",
            redirect_uri: "http://localhost:1234/callback",
            scope: Some("openid email https://www.googleapis.com/auth/contacts"),
            now: Utc::now(),
        },
    )
    .await
    .err()
    .ok_or("expected missing contacts scope error")?;
    assert!(
        err.to_string()
            .contains("Google Contacts permission was not granted"),
        "unexpected error: {err}"
    );
    Ok(())
}

#[tokio::test]
async fn photo_reencoding_echo_does_not_loop_but_real_remote_change_pulls()
-> Result<(), Box<dyn std::error::Error>> {
    struct EchoPhotoClient {
        provider: ProviderKind,
        pull_state: Arc<Mutex<(String, String)>>,
        push_count: Arc<Mutex<usize>>,
    }
    impl ProviderClient for EchoPhotoClient {
        fn provider(&self) -> ProviderKind {
            self.provider
        }
        fn pull<'a>(
            &'a self,
            _creds: &'a ProviderCredentials,
            _sync_token: Option<&'a str>,
        ) -> BoxFuture<'a, Result<PullResult, SyncError>> {
            let (etag, ph) = self
                .pull_state
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            Box::pin(async move {
                Ok(PullResult {
                    records: vec![RemoteContactRecord {
                        provider: Some(self.provider),
                        remote_id: "people/photo-1".to_owned(),
                        etag: Some(etag),
                        first_name: "Photo".to_owned(),
                        last_name: "User".to_owned(),
                        emails: vec![EmailEntry {
                            label: "Work".to_owned(),
                            email: "photo@example.org".to_owned(),
                        }],
                        avatar_bytes: Some(ph.as_bytes().to_vec()),
                        avatar_hash: Some(ph),
                        ..RemoteContactRecord::default()
                    }],
                    ..PullResult::default()
                })
            })
        }
        fn push<'a>(
            &'a self,
            _creds: &'a ProviderCredentials,
            contact: &'a CanonicalContact,
            _existing_link: Option<&'a ProviderLink>,
            _existing_remote: &'a [RemoteContactRecord],
            _group_names: &'a [String],
        ) -> BoxFuture<'a, Result<PushResult, SyncError>> {
            if let Ok(mut c) = self.push_count.lock() {
                *c += 1;
            }
            let av = contact.avatar_hash.clone();
            Box::pin(async move {
                Ok(PushResult {
                    remote_id: "people/photo-1".to_owned(),
                    etag: Some("etag-2".to_owned()),
                    raw_vcard: None,
                    conflict: false,
                    synced_avatar_hash: av,
                    skipped: false,
                    skip_reason: None,
                    metadata: BTreeMap::new(),
                })
            })
        }
        fn delete_contact<'a>(
            &'a self,
            _creds: &'a ProviderCredentials,
            _remote_id: &'a str,
        ) -> BoxFuture<'a, Result<bool, SyncError>> {
            Box::pin(async { Ok(true) })
        }
    }

    let now = Utc::now();
    let acc_g = AccountConfig {
        id: "google-a".to_owned(),
        name: "Google A".to_owned(),
        provider: ProviderKind::Google,
        enabled: true,
        sync_direction: SyncDirection::TwoWay,
        auto_sync_minutes: 15,
        account_profile: AccountProfile::All,
        scoped_groups: Vec::new(),
        account_email: Some("a@example.org".to_owned()),
        server_url: None,
        carddav_preset: None,
        last_error: None,
    };
    let acc_m = AccountConfig {
        id: "google-b".to_owned(),
        name: "Google B".to_owned(),
        provider: ProviderKind::Google,
        enabled: true,
        sync_direction: SyncDirection::TwoWay,
        auto_sync_minutes: 15,
        account_profile: AccountProfile::All,
        scoped_groups: Vec::new(),
        account_email: Some("b@example.org".to_owned()),
        server_url: None,
        carddav_preset: None,
        last_error: None,
    };
    let mut contact = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "Photo".to_owned(),
        last_name: "User".to_owned(),
        emails: vec![EmailEntry {
            label: "Work".to_owned(),
            email: "photo@example.org".to_owned(),
        }],
        avatar_bytes: Some(b"local-img".to_vec()),
        avatar_hash: Some("hash-local".to_owned()),
        ..CanonicalContact::default()
    };
    let base_hash = contactscraft_core::compute_contact_hash(&contact);
    for acc_id in ["google-a", "google-b"] {
        contact.links.insert(
            acc_id.to_owned(),
            ProviderLink {
                provider: ProviderKind::Google,
                remote_id: "people/photo-1".to_owned(),
                etag: Some("etag-1".to_owned()),
                last_synced_hash: Some(base_hash.clone()),
                last_synced_avatar_hash: Some("hash-local".to_owned()),
                last_pushed_photo_hash: Some("hash-local".to_owned()),
                last_pushed_at: Some(now),
                raw_vcard: None,
                read_only: false,
                read_only_reason: None,
                metadata: BTreeMap::new(),
            },
        );
    }

    let mut state = HubState {
        contacts: vec![contact],
        accounts: vec![acc_g, acc_m],
        ..HubState::default()
    };
    let photo_a = Arc::new(Mutex::new((
        "etag-2".to_owned(),
        "hash-reencoded-a".to_owned(),
    )));
    let photo_b = Arc::new(Mutex::new((
        "etag-2".to_owned(),
        "hash-reencoded-b".to_owned(),
    )));
    let pushes_a = Arc::new(Mutex::new(0usize));
    let pushes_b = Arc::new(Mutex::new(0usize));

    let mut connectors: HashMap<String, Arc<dyn ProviderClient>> = HashMap::new();
    connectors.insert(
        "google-a".to_owned(),
        Arc::new(EchoPhotoClient {
            provider: ProviderKind::Google,
            pull_state: Arc::clone(&photo_a),
            push_count: Arc::clone(&pushes_a),
        }),
    );
    connectors.insert(
        "google-b".to_owned(),
        Arc::new(EchoPhotoClient {
            provider: ProviderKind::Google,
            pull_state: Arc::clone(&photo_b),
            push_count: Arc::clone(&pushes_b),
        }),
    );
    let mut creds = HashMap::new();
    for id in ["google-a", "google-b"] {
        creds.insert(
            id.to_owned(),
            ProviderCredentials::OAuth2 {
                client_id: "cid".to_owned(),
                client_secret: None,
                tenant_id: None,
                access_token: "tok".to_owned(),
                refresh_token: None,
                expires_at: None,
                email: None,
            },
        );
    }

    let engine = HubSyncEngine::new();
    // 1. Both providers echo back re-encoded JPEG hashes; baseline stays unchanged (no ping-pong).
    let r1 = engine
        .sync_with_connectors(
            &mut state,
            &connectors,
            &creds,
            SyncRunParams {
                provider_filter: None,
                force: false,
                now,
            },
        )
        .await?;
    assert_eq!(r1.pulled, 0);
    assert_eq!(r1.pushed, 0);
    assert_eq!(state.contacts[0].avatar_hash.as_deref(), Some("hash-local"));
    assert_eq!(
        state.contacts[0].links["google-a"]
            .metadata
            .get("last_synced_remote_photo_hash")
            .map(String::as_str),
        Some("hash-reencoded-a")
    );

    // 2. A genuine remote photo edit on Google A (new ETag + third hash) IS pulled and pushed to Google B.
    if let Ok(mut g) = photo_a.lock() {
        *g = ("etag-3".to_owned(), "hash-edited-remotely".to_owned());
    }
    let r2 = engine
        .sync_with_connectors(
            &mut state,
            &connectors,
            &creds,
            SyncRunParams {
                provider_filter: None,
                force: false,
                now: now + chrono::Duration::seconds(5),
            },
        )
        .await?;
    assert_eq!(r2.pulled, 1);
    assert_eq!(
        state.contacts[0].avatar_hash.as_deref(),
        Some("hash-edited-remotely")
    );
    Ok(())
}

#[tokio::test]
async fn group_membership_edit_pushes_and_clears_pending_state()
-> Result<(), Box<dyn std::error::Error>> {
    use std::sync::Mutex;

    type GroupPushLog = Arc<Mutex<Vec<(String, Vec<String>)>>>;

    struct GroupSyncSpy {
        pushed_contacts: GroupPushLog,
        pushed_group_members: GroupPushLog,
    }

    impl ProviderClient for GroupSyncSpy {
        fn provider(&self) -> ProviderKind {
            ProviderKind::Google
        }

        fn pull<'a>(
            &'a self,
            _creds: &'a ProviderCredentials,
            _sync_token: Option<&'a str>,
        ) -> BoxFuture<'a, Result<PullResult, SyncError>> {
            Box::pin(async { Ok(PullResult::default()) })
        }

        fn push<'a>(
            &'a self,
            _creds: &'a ProviderCredentials,
            contact: &'a CanonicalContact,
            existing_link: Option<&'a contactscraft_core::ProviderLink>,
            _remote_snapshot: &'a [RemoteContactRecord],
            group_names: &'a [String],
        ) -> BoxFuture<'a, Result<PushResult, SyncError>> {
            let rid = existing_link
                .map(|l| l.remote_id.clone())
                .unwrap_or_else(|| "people/c1".to_owned());
            if let Ok(mut guard) = self.pushed_contacts.lock() {
                guard.push((rid.clone(), group_names.to_vec()));
            }
            Box::pin(async move {
                Ok(PushResult {
                    remote_id: rid,
                    etag: Some("etag-2".to_owned()),
                    raw_vcard: None,
                    conflict: false,
                    synced_avatar_hash: contact.avatar_hash.clone(),
                    skipped: false,
                    skip_reason: None,
                    metadata: BTreeMap::new(),
                })
            })
        }

        fn delete_contact<'a>(
            &'a self,
            _creds: &'a ProviderCredentials,
            _remote_id: &'a str,
        ) -> BoxFuture<'a, Result<bool, SyncError>> {
            Box::pin(async { Ok(true) })
        }

        fn push_group<'a>(
            &'a self,
            _creds: &'a ProviderCredentials,
            _group_id: &'a str,
            name: &'a str,
            existing_remote_id: Option<&'a str>,
            member_remote_ids: &'a [String],
        ) -> BoxFuture<'a, Result<Option<String>, SyncError>> {
            let rid = existing_remote_id
                .map(str::to_owned)
                .unwrap_or_else(|| "contactGroups/vip".to_owned());
            if let Ok(mut guard) = self.pushed_group_members.lock() {
                guard.push((name.to_owned(), member_remote_ids.to_vec()));
            }
            Box::pin(async move { Ok(Some(rid)) })
        }
    }

    let now = Utc::now();
    let group_id = Uuid::new_v4();
    let mut contact = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "Nadia".to_owned(),
        last_name: "Kowalski".to_owned(),
        groups: vec![group_id],
        dirty_providers: vec!["google-1".to_owned()],
        updated_at: Some(now),
        ..CanonicalContact::default()
    };
    let unchanged_hash = contactscraft_core::compute_contact_hash(&contact);
    let unchanged_content_hash = contactscraft_core::compute_contact_content_hash(&contact);
    let mut link_meta = BTreeMap::new();
    link_meta.insert("last_synced_remote_hash".to_owned(), unchanged_content_hash);
    contact.links.insert(
        "google-1".to_owned(),
        contactscraft_core::ProviderLink {
            provider: ProviderKind::Google,
            remote_id: "people/c42".to_owned(),
            etag: Some("etag-1".to_owned()),
            last_synced_hash: Some(unchanged_hash),
            last_synced_avatar_hash: None,
            last_pushed_photo_hash: None,
            last_pushed_at: Some(now - chrono::Duration::minutes(5)),
            raw_vcard: None,
            read_only: false,
            read_only_reason: None,
            metadata: link_meta,
        },
    );

    let mut state = HubState {
        accounts: vec![AccountConfig {
            id: "google-1".to_owned(),
            name: "Google".to_owned(),
            provider: ProviderKind::Google,
            enabled: true,
            sync_direction: SyncDirection::TwoWay,
            auto_sync_minutes: 15,
            account_profile: AccountProfile::All,
            scoped_groups: Vec::new(),
            account_email: Some("nadia@example.com".to_owned()),
            server_url: None,
            carddav_preset: None,
            last_error: None,
        }],
        groups: vec![contactscraft_core::ContactGroup {
            id: group_id,
            name: "VIP".to_owned(),
            origin: contactscraft_core::GroupOrigin::Sync,
            provider: contactscraft_core::GroupProviderKind::Google,
            remote_id: Some("contactGroups/vip".to_owned()),
            remote_ids: BTreeMap::from([("google-1".to_owned(), "contactGroups/vip".to_owned())]),
            members: vec![contact.id],
        }],
        contacts: vec![contact],
        ..HubState::default()
    };

    // Before sync, the group-only edit shows as pending.
    let pre_plan = contactscraft_core::compute_dry_run_plan(
        &state.contacts,
        &state.groups,
        &state.deleted_contacts,
        &state.deleted_groups,
        &state.accounts,
    );
    assert_eq!(
        pre_plan.total, 1,
        "group edit should appear as pending before sync"
    );

    let pushed_contacts = Arc::new(Mutex::new(Vec::new()));
    let pushed_group_members = Arc::new(Mutex::new(Vec::new()));
    let mut connectors: HashMap<String, Arc<dyn ProviderClient>> = HashMap::new();
    connectors.insert(
        "google-1".to_owned(),
        Arc::new(GroupSyncSpy {
            pushed_contacts: Arc::clone(&pushed_contacts),
            pushed_group_members: Arc::clone(&pushed_group_members),
        }),
    );
    let mut creds = HashMap::new();
    creds.insert("google-1".to_owned(), oauth_creds());

    let report = HubSyncEngine::new()
        .sync_with_connectors(
            &mut state,
            &connectors,
            &creds,
            SyncRunParams {
                provider_filter: None,
                force: false,
                now,
            },
        )
        .await?;

    assert_eq!(
        report.pushed, 1,
        "dirty_providers must trigger Phase 3 push"
    );
    assert!(
        state.contacts[0].dirty_providers.is_empty(),
        "dirty_providers must be cleared after successful push"
    );
    assert_eq!(
        pushed_contacts
            .lock()
            .map_err(|e| e.to_string())?
            .as_slice(),
        &[("people/c42".to_owned(), vec!["VIP".to_owned()])]
    );
    assert_eq!(
        pushed_group_members
            .lock()
            .map_err(|e| e.to_string())?
            .as_slice(),
        &[("VIP".to_owned(), vec!["people/c42".to_owned()])]
    );

    // After sync, pending count must drop to 0.
    let post_plan = contactscraft_core::compute_dry_run_plan(
        &state.contacts,
        &state.groups,
        &state.deleted_contacts,
        &state.deleted_groups,
        &state.accounts,
    );
    assert_eq!(
        post_plan.total, 0,
        "contact must no longer remain pending after sync"
    );
    Ok(())
}

#[test]
fn icloud_photo_compression_stays_under_224kb_vcard_ceiling()
-> Result<(), Box<dyn std::error::Error>> {
    use contactscraft_sync::{ICLOUD_MAX_PHOTO_BYTES, prepare_icloud_photo_jpeg};
    use contactscraft_vcard::{embed_vcard_photo, extract_vcard_photo};
    use image::{ImageBuffer, Rgba};

    // Deterministic high-entropy 1600x1200 RGBA image (> 224 KB uncompressed/high-quality JPEG).
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let img = ImageBuffer::from_fn(1600, 1200, |_x, _y| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let r = (state >> 56) as u8;
        let g = (state >> 48) as u8;
        let b = (state >> 40) as u8;
        Rgba([r, g, b, 255])
    });
    let mut raw_png = Vec::new();
    image::DynamicImage::ImageRgba8(img).write_to(
        &mut std::io::Cursor::new(&mut raw_png),
        image::ImageFormat::Png,
    )?;
    assert!(raw_png.len() > 224 * 1024);

    let compressed = prepare_icloud_photo_jpeg(&raw_png)?;
    assert!(
        compressed.len() <= ICLOUD_MAX_PHOTO_BYTES,
        "compressed photo ({} bytes) exceeded iCloud cap ({ICLOUD_MAX_PHOTO_BYTES})",
        compressed.len()
    );

    let base_vcard = "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:ffffffff-6666-4666-8666-666666666666\r\nFN:Photo Limit Test\r\nN:Test;Photo Limit;;;\r\nEND:VCARD\r\n";
    let embedded = embed_vcard_photo(base_vcard, &compressed);
    assert!(
        embedded.len() < 224 * 1024,
        "embedded vCard ({} bytes) exceeded 224 KB iCloud ceiling",
        embedded.len()
    );
    for physical in embedded.split("\r\n") {
        assert!(
            physical.len() <= 75,
            "physical line exceeded 75 bytes ({}): {physical}",
            physical.len()
        );
    }
    let recovered = extract_vcard_photo(&embedded).ok_or("expected embedded photo to extract")?;
    assert_eq!(recovered.bytes, compressed);
    Ok(())
}

#[tokio::test]
async fn generic_carddav_well_known_discovery_and_read_only_privilege_guard()
-> Result<(), Box<dyn std::error::Error>> {
    use contactscraft_sync::{CardDavPreset, GenericCardDavConnector};

    let well_known_hits = Arc::new(std::sync::Mutex::new(0usize));
    let wk_clone = Arc::clone(&well_known_hits);
    let (base_url, _seen) = spawn_mock_server(move |method, path| {
        if method == "PROPFIND" && path == "/.well-known/carddav" {
            *wk_clone.lock().unwrap_or_else(|e| e.into_inner()) += 1;
            return (
                207,
                "application/xml".to_owned(),
                r#"<d:multistatus xmlns:d="DAV:"><d:response><d:href>/.well-known/carddav</d:href><d:propstat><d:prop><d:current-user-principal><d:href>/dav/principal/</d:href></d:current-user-principal></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#.to_owned(),
                Vec::new(),
            );
        }
        if method == "PROPFIND" && path == "/dav/principal/" {
            return (
                207,
                "application/xml".to_owned(),
                r#"<d:multistatus xmlns:d="DAV:" xmlns:card="urn:ietf:params:xml:ns:carddav"><d:response><d:href>/dav/principal/</d:href><d:propstat><d:prop><card:addressbook-home-set><d:href>/dav/home/</d:href></card:addressbook-home-set></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#.to_owned(),
                Vec::new(),
            );
        }
        if method == "PROPFIND" && path == "/dav/home/" {
            return (
                207,
                "application/xml".to_owned(),
                r#"<d:multistatus xmlns:d="DAV:" xmlns:card="urn:ietf:params:xml:ns:carddav"><d:response><d:href>/dav/home/system/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/><card:addressbook/></d:resourcetype><d:current-user-privilege-set><d:privilege><d:read/></d:privilege></d:current-user-privilege-set></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#.to_owned(),
                Vec::new(),
            );
        }
        (404, "text/plain".to_owned(), String::new(), Vec::new())
    })
    .await?;

    let connector = GenericCardDavConnector::new(CardDavPreset::Fastmail, &base_url);
    let creds = ProviderCredentials::AppPassword {
        apple_id: "user@example.org".to_owned(),
        app_password: "synthetic-password".to_owned(),
    };
    let book_url = connector.discover_addressbook(&creds).await?;
    assert!(book_url.ends_with("/dav/home/system"));
    assert_eq!(
        *well_known_hits.lock().unwrap_or_else(|e| e.into_inner()),
        1
    );
    assert!(connector.is_read_only().await);

    let contact = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "Read".to_owned(),
        last_name: "Only".to_owned(),
        ..CanonicalContact::default()
    };
    let push_res = connector.push_contact(&creds, &contact, None, &[]).await?;
    assert!(push_res.skipped);
    assert_eq!(
        push_res.skip_reason.as_deref(),
        Some("read-only CardDAV addressbook")
    );
    assert!(
        !connector
            .delete_resource_with_etag(&creds, "item.vcf", None)
            .await?
    );
    Ok(())
}

#[tokio::test]
async fn generic_carddav_categories_groups_and_original_uid_preservation()
-> Result<(), Box<dyn std::error::Error>> {
    use contactscraft_sync::{CardDavPreset, GenericCardDavConnector};

    let put_path = Arc::new(std::sync::Mutex::new(String::new()));
    let pp_clone = Arc::clone(&put_path);
    let report_xml = r#"<d:multistatus xmlns:d="DAV:" xmlns:card="urn:ietf:params:xml:ns:carddav">
  <d:response>
    <d:href>/book/custom-uid-42.vcf</d:href>
    <d:propstat>
      <d:prop>
        <d:getetag>"etag-cat-1"</d:getetag>
        <card:address-data><![CDATA[BEGIN:VCARD
VERSION:3.0
UID:custom-uid-42
N:Rostova;Elena;;;
FN:Elena Rostova
EMAIL;TYPE=WORK:elena@example.org
CATEGORIES:Leadership,Product
END:VCARD]]></card:address-data>
      </d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
</d:multistatus>"#
        .to_owned();

    let (base_url, _seen) = spawn_mock_server(move |method, path| {
        if method == "REPORT" {
            return (207, "application/xml".to_owned(), report_xml.clone(), Vec::new());
        }
        if method == "PROPFIND" {
            return (
                207,
                "application/xml".to_owned(),
                r#"<d:multistatus xmlns:d="DAV:"><d:response><d:href>/book/</d:href><d:propstat><d:prop><d:sync-token>tok-1</d:sync-token></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#.to_owned(),
                Vec::new(),
            );
        }
        if method == "PUT" {
            *pp_clone.lock().unwrap_or_else(|e| e.into_inner()) = path.to_owned();
            return (
                204,
                "text/plain".to_owned(),
                String::new(),
                vec![("ETag".to_owned(), "\"etag-cat-2\"".to_owned())],
            );
        }
        (404, "text/plain".to_owned(), String::new(), Vec::new())
    })
    .await?;

    let connector = GenericCardDavConnector::new(CardDavPreset::Custom, &base_url)
        .with_addressbook_url(&format!("{base_url}/book"));
    let creds = ProviderCredentials::AppPassword {
        apple_id: "demo".to_owned(),
        app_password: "demo".to_owned(),
    };
    let pulled = connector.pull_addressbook_with_token(&creds, None).await?;
    assert_eq!(pulled.records.len(), 1);
    assert_eq!(pulled.groups.len(), 2);
    assert!(pulled.groups.iter().any(|g| g.name == "Leadership"));
    assert!(pulled.groups.iter().any(|g| g.name == "Product"));

    let contact = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "Elena".to_owned(),
        last_name: "Rostova".to_owned(),
        ..CanonicalContact::default()
    };
    let existing_link = contactscraft_core::ProviderLink {
        provider: ProviderKind::CardDav,
        remote_id: "/book/custom-uid-42.vcf".to_owned(),
        etag: Some("etag-cat-1".to_owned()),
        last_synced_hash: None,
        last_synced_avatar_hash: None,
        last_pushed_photo_hash: None,
        last_pushed_at: None,
        raw_vcard: None,
        read_only: false,
        read_only_reason: None,
        metadata: BTreeMap::new(),
    };
    let res = connector
        .push_contact(
            &creds,
            &contact,
            Some(&existing_link),
            &["Leadership".to_owned(), "Design".to_owned()],
        )
        .await?;
    assert_eq!(res.etag.as_deref(), Some("etag-cat-2"));
    assert_eq!(
        *put_path.lock().unwrap_or_else(|e| e.into_inner()),
        "/book/custom-uid-42.vcf"
    );
    let sent_vcard = res.raw_vcard.as_deref().ok_or("missing raw_vcard")?;
    assert!(sent_vcard.contains("UID:custom-uid-42"));
    assert!(sent_vcard.contains("CATEGORIES:Design,Leadership"));
    Ok(())
}

#[tokio::test]
async fn yahoo_preset_skips_well_known_retries_503_and_skips_groups()
-> Result<(), Box<dyn std::error::Error>> {
    use contactscraft_sync::{CardDavPreset, GenericCardDavConnector};

    let wk_seen = Arc::new(std::sync::Mutex::new(false));
    let root_attempts = Arc::new(std::sync::Mutex::new(0usize));
    let wk_clone = Arc::clone(&wk_seen);
    let ra_clone = Arc::clone(&root_attempts);

    let (base_url, _seen) = spawn_mock_server(move |method, path| {
        if path == "/.well-known/carddav" {
            *wk_clone.lock().unwrap_or_else(|e| e.into_inner()) = true;
            return (301, "text/plain".to_owned(), String::new(), Vec::new());
        }
        if method == "PROPFIND" && path == "/" {
            let mut n = ra_clone.lock().unwrap_or_else(|e| e.into_inner());
            *n += 1;
            if *n == 1 {
                return (503, "text/plain".to_owned(), "unavailable".to_owned(), Vec::new());
            }
            return (
                207,
                "application/xml".to_owned(),
                r#"<d:multistatus xmlns:d="DAV:"><d:response><d:href>/</d:href><d:propstat><d:prop><d:current-user-principal><d:href>/principals/users/demo/</d:href></d:current-user-principal></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#.to_owned(),
                Vec::new(),
            );
        }
        if method == "PROPFIND" && path == "/principals/users/demo/" {
            return (
                207,
                "application/xml".to_owned(),
                r#"<d:multistatus xmlns:d="DAV:" xmlns:card="urn:ietf:params:xml:ns:carddav"><d:response><d:href>/principals/users/demo/</d:href><d:propstat><d:prop><card:addressbook-home-set><d:href>/dav/demo/</d:href></card:addressbook-home-set></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#.to_owned(),
                Vec::new(),
            );
        }
        if method == "PROPFIND" && path == "/dav/demo/" {
            return (
                207,
                "application/xml".to_owned(),
                r#"<d:multistatus xmlns:d="DAV:" xmlns:card="urn:ietf:params:xml:ns:carddav"><d:response><d:href>/dav/demo/AB/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/><card:addressbook/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#.to_owned(),
                Vec::new(),
            );
        }
        (404, "text/plain".to_owned(), String::new(), Vec::new())
    })
    .await?;

    let connector =
        GenericCardDavConnector::new(CardDavPreset::Yahoo, &base_url).with_retry_base_ms(5);
    let creds = ProviderCredentials::AppPassword {
        apple_id: "demo@yahoo.com".to_owned(),
        app_password: "synthetic-app-password".to_owned(),
    };
    let book_url = connector.discover_addressbook(&creds).await?;
    assert!(book_url.ends_with("/dav/demo/AB"));
    assert!(!*wk_seen.lock().unwrap_or_else(|e| e.into_inner()));
    assert_eq!(*root_attempts.lock().unwrap_or_else(|e| e.into_inner()), 2);

    // Yahoo GroupMode::None skips group vCard uploads cleanly.
    let pushed_group = connector.push_group(&creds, "grp-1", "Family", &[]).await?;
    assert!(pushed_group.is_none());
    Ok(())
}

#[tokio::test]
async fn nextcloud_login_flow_v2_poll_discovery_and_revoke()
-> Result<(), Box<dyn std::error::Error>> {
    use contactscraft_sync::{
        CardDavPreset, GenericCardDavConnector, poll_nextcloud_login_flow,
        revoke_nextcloud_app_password, start_nextcloud_login_flow,
    };
    use std::time::Duration;

    let poll_attempts = Arc::new(std::sync::Mutex::new(0usize));
    let revoked = Arc::new(std::sync::Mutex::new(false));
    let pa_clone = Arc::clone(&poll_attempts);
    let rev_clone = Arc::clone(&revoked);
    let server_holder: Arc<std::sync::Mutex<String>> =
        Arc::new(std::sync::Mutex::new(String::new()));
    let sh_clone = Arc::clone(&server_holder);

    let (base_url, _seen) = spawn_mock_server(move |method, path| {
        let base = sh_clone.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if method == "POST" && path == "/index.php/login/v2" {
            return (
                200,
                "application/json".to_owned(),
                format!(
                    r#"{{"login":"{base}/login/v2/flow/abc","poll":{{"token":"tok-nc-1","endpoint":"{base}/login/v2/poll"}}}}"#
                ),
                Vec::new(),
            );
        }
        if method == "POST" && path == "/login/v2/poll" {
            let mut n = pa_clone.lock().unwrap_or_else(|e| e.into_inner());
            *n += 1;
            if *n == 1 {
                return (404, "application/json".to_owned(), "{}".to_owned(), Vec::new());
            }
            return (
                200,
                "application/json".to_owned(),
                format!(
                    r#"{{"server":"{base}","loginName":"alice","appPassword":"synthetic-nc-app-pw"}}"#
                ),
                Vec::new(),
            );
        }
        if method == "PROPFIND" && path == "/.well-known/carddav" {
            return (
                207,
                "application/xml".to_owned(),
                r#"<d:multistatus xmlns:d="DAV:"><d:response><d:href>/.well-known/carddav</d:href><d:propstat><d:prop><d:current-user-principal><d:href>/remote.php/dav/principals/users/alice/</d:href></d:current-user-principal></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#.to_owned(),
                Vec::new(),
            );
        }
        if method == "PROPFIND" && path == "/remote.php/dav/principals/users/alice/" {
            return (
                207,
                "application/xml".to_owned(),
                r#"<d:multistatus xmlns:d="DAV:" xmlns:card="urn:ietf:params:xml:ns:carddav"><d:response><d:href>/remote.php/dav/principals/users/alice/</d:href><d:propstat><d:prop><card:addressbook-home-set><d:href>/remote.php/dav/addressbooks/users/alice/</d:href></card:addressbook-home-set></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#.to_owned(),
                Vec::new(),
            );
        }
        if method == "PROPFIND" && path == "/remote.php/dav/addressbooks/users/alice/" {
            // Read-only System Address Book listed FIRST, writable Personal book SECOND.
            return (
                207,
                "application/xml".to_owned(),
                r#"<d:multistatus xmlns:d="DAV:" xmlns:card="urn:ietf:params:xml:ns:carddav">
                  <d:response>
                    <d:href>/remote.php/dav/addressbooks/users/alice/system/</d:href>
                    <d:propstat><d:prop>
                      <d:resourcetype><d:collection/><card:addressbook/></d:resourcetype>
                      <d:current-user-privilege-set><d:privilege><d:read/></d:privilege></d:current-user-privilege-set>
                    </d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat>
                  </d:response>
                  <d:response>
                    <d:href>/remote.php/dav/addressbooks/users/alice/contacts/</d:href>
                    <d:propstat><d:prop>
                      <d:resourcetype><d:collection/><card:addressbook/></d:resourcetype>
                      <d:current-user-privilege-set><d:privilege><d:read/></d:privilege><d:privilege><d:write/></d:privilege></d:current-user-privilege-set>
                    </d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat>
                  </d:response>
                </d:multistatus>"#.to_owned(),
                Vec::new(),
            );
        }
        if method == "DELETE" && path == "/ocs/v2.php/core/apppassword" {
            *rev_clone.lock().unwrap_or_else(|e| e.into_inner()) = true;
            return (200, "application/xml".to_owned(), String::new(), Vec::new());
        }
        (404, "text/plain".to_owned(), String::new(), Vec::new())
    })
    .await?;
    *server_holder.lock().unwrap_or_else(|e| e.into_inner()) = base_url.clone();

    let client = contactscraft_sync::build_sync_http_client();
    let init = start_nextcloud_login_flow(&client, &base_url, "ContactsCraft/test").await?;
    assert!(init.login_url.contains("/login/v2/flow/abc"));

    let creds = poll_nextcloud_login_flow(
        &client,
        &init.poll_endpoint,
        &init.poll_token,
        Duration::from_secs(5),
        Duration::from_millis(10),
    )
    .await?;
    assert_eq!(creds.login_name, "alice");
    assert_eq!(creds.app_password, "synthetic-nc-app-pw");
    assert_eq!(*poll_attempts.lock().unwrap_or_else(|e| e.into_inner()), 2);

    let connector = GenericCardDavConnector::new(CardDavPreset::Nextcloud, &creds.server);
    let book_url = connector
        .discover_addressbook(&ProviderCredentials::AppPassword {
            apple_id: creds.login_name.clone(),
            app_password: creds.app_password.clone(),
        })
        .await?;
    assert!(
        book_url.ends_with("/remote.php/dav/addressbooks/users/alice/contacts"),
        "expected writable personal addressbook to be preferred, got {book_url}"
    );
    assert!(!connector.is_read_only().await);

    revoke_nextcloud_app_password(
        &client,
        &creds.server,
        &creds.login_name,
        &creds.app_password,
    )
    .await?;
    assert!(*revoked.lock().unwrap_or_else(|e| e.into_inner()));
    Ok(())
}

#[tokio::test]
async fn carddav_and_nextcloud_reject_remote_plaintext_http()
-> Result<(), Box<dyn std::error::Error>> {
    use contactscraft_sync::{
        CardDavPreset, GenericCardDavConnector, normalize_nextcloud_server_url,
    };

    assert!(normalize_nextcloud_server_url("http://cloud.example.com").is_err());
    assert!(normalize_nextcloud_server_url("https://cloud.example.com").is_ok());
    assert!(normalize_nextcloud_server_url("http://127.0.0.1:8088").is_ok());
    assert!(normalize_nextcloud_server_url("http://localhost:8088").is_ok());

    let insecure =
        GenericCardDavConnector::new(CardDavPreset::Custom, "http://contacts.example.com");
    let creds = ProviderCredentials::AppPassword {
        apple_id: "demo@example.com".to_owned(),
        app_password: "synthetic-password".to_owned(),
    };
    let err = insecure
        .discover_addressbook(&creds)
        .await
        .err()
        .ok_or("expected remote plaintext http:// to be rejected")?;
    assert!(err.to_string().contains("https://"));
    Ok(())
}

#[tokio::test]
async fn enrichment_gravatar_domain_metadata_and_byok_search_mock_http()
-> Result<(), Box<dyn std::error::Error>> {
    use contactscraft_core::{ByokSearchProvider, EnrichmentField, EnrichmentSource};
    use contactscraft_sync::{
        ByokSearchConfig, build_enrichment_http_client, fetch_byok_search_suggestions,
        fetch_domain_metadata, fetch_gravatar_profile, gravatar_email_hash,
    };

    let expected_hash = gravatar_email_hash("Ada@Acme.Example ");
    let (base, _seen) = spawn_mock_server(move |method, path| {
        if method != "GET" {
            return (405, "text/plain".to_owned(), String::new(), Vec::new());
        }
        if path == format!("/{expected_hash}.json") {
            let body = serde_json::json!({
                "entry": [{
                    "displayName": "Ada Lovelace",
                    "job_title": "Principal Engineer",
                    "company": "Analytical Engines",
                    "profileUrl": "https://gravatar.com/ada",
                    "thumbnailUrl": "https://gravatar.com/avatar/ada"
                }]
            })
            .to_string();
            return (200, "application/json".to_owned(), body, Vec::new());
        }
        if path.ends_with(".json") {
            return (404, "application/json".to_owned(), "{}".to_owned(), Vec::new());
        }
        if path == "/" {
            let html = r#"<html><head><title>Acme</title><meta property="og:site_name" content="Acme Corp"><meta property="og:image" content="/og.png"><link rel="icon" href="/favicon.ico"></head></html>"#.to_owned();
            return (200, "text/html".to_owned(), html, Vec::new());
        }
        if path.starts_with("/res/v1/web/search") {
            let body = serde_json::json!({
                "web": {
                    "results": [{
                        "title": "Ada Lovelace - Staff Scientist - Acme Corp | LinkedIn",
                        "url": "https://www.linkedin.com/in/ada-lovelace?ref=1",
                        "description": "London"
                    }]
                }
            })
            .to_string();
            return (200, "application/json".to_owned(), body, Vec::new());
        }
        if path.starts_with("/v1/search") || path.starts_with("/search") {
            let body = serde_json::json!({
                "results": [{
                    "title": "Ada Lovelace – VP Math at Acme Corp | LinkedIn",
                    "url": "https://www.linkedin.com/in/ada-lovelace",
                    "content": "Math lead"
                }]
            })
            .to_string();
            return (200, "application/json".to_owned(), body, Vec::new());
        }
        (404, "text/plain".to_owned(), String::new(), Vec::new())
    })
    .await?;

    let client = build_enrichment_http_client()?;
    let grav = fetch_gravatar_profile(&client, &base, "Ada@Acme.Example ")
        .await?
        .ok_or("expected gravatar profile")?;
    assert_eq!(grav.display_name.as_deref(), Some("Ada Lovelace"));
    assert_eq!(grav.job_title.as_deref(), Some("Principal Engineer"));
    assert!(
        fetch_gravatar_profile(&client, &base, "missing@acme.example")
            .await?
            .is_none()
    );

    let meta = fetch_domain_metadata(&client, &base)
        .await?
        .ok_or("expected domain metadata")?;
    assert_eq!(meta.site_name.as_deref(), Some("Acme Corp"));
    assert_eq!(
        meta.og_image.as_deref(),
        Some(format!("{base}/og.png").as_str())
    );
    assert_eq!(
        meta.favicon_url.as_deref(),
        Some(format!("{base}/favicon.ico").as_str())
    );

    let contact = CanonicalContact {
        first_name: "Ada".to_owned(),
        last_name: "Lovelace".to_owned(),
        company: Some("Acme Corp".to_owned()),
        ..CanonicalContact::default()
    };
    let now = Utc::now();

    let brave = fetch_byok_search_suggestions(
        &client,
        &ByokSearchConfig {
            provider: ByokSearchProvider::Brave,
            api_key: Some("synthetic-brave-key".to_owned()),
            brave_base_url: Some(base.clone()),
            ..ByokSearchConfig::default()
        },
        &contact,
        now,
    )
    .await?;
    assert!(brave.iter().any(|s| {
        s.source == EnrichmentSource::BraveSearch
            && s.field == EnrichmentField::Title
            && s.suggested_value == "Staff Scientist"
    }));

    let tiny = fetch_byok_search_suggestions(
        &client,
        &ByokSearchConfig {
            provider: ByokSearchProvider::TinySearch,
            api_key: Some("synthetic-tiny-key".to_owned()),
            tinysearch_base_url: Some(base.clone()),
            ..ByokSearchConfig::default()
        },
        &contact,
        now,
    )
    .await?;
    assert!(tiny.iter().any(|s| {
        s.source == EnrichmentSource::TinySearch
            && s.field == EnrichmentField::Title
            && s.suggested_value == "VP Math"
    }));

    let searx = fetch_byok_search_suggestions(
        &client,
        &ByokSearchConfig {
            provider: ByokSearchProvider::SearXng,
            searxng_url: Some(base),
            ..ByokSearchConfig::default()
        },
        &contact,
        now,
    )
    .await?;
    assert!(searx.iter().any(|s| {
        s.source == EnrichmentSource::SearXng && s.field == EnrichmentField::LinkedInUrl
    }));
    Ok(())
}

#[tokio::test]
async fn local_llm_probe_signature_parse_and_duplicate_adjudication()
-> Result<(), Box<dyn std::error::Error>> {
    use contactscraft_sync::{
        LocalLlmRuntimeKind, adjudicate_borderline_duplicate, build_local_llm_http_client,
        parse_signature_with_local_llm, probe_local_llm_endpoints,
    };

    let (base, _seen) = spawn_mock_server(|method, path| {
        if method == "GET" && path == "/v1/models" {
            let body = serde_json::json!({
                "data": [{ "id": "llama3.2-local" }]
            })
            .to_string();
            return (200, "application/json".to_owned(), body, Vec::new());
        }
        if method == "POST" && path == "/v1/chat/completions" {
            // Return signature JSON when called first; verdict JSON if called via content marker.
            static CALL_COUNT: std::sync::atomic::AtomicUsize =
                std::sync::atomic::AtomicUsize::new(0);
            let idx = CALL_COUNT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let content = if idx == 0 {
                r#"```json
{"first_name":"Grace","last_name":"Hopper","company":"US Navy","title":"Rear Admiral","emails":["grace@navy.example"],"phones":["+14155550199"]}
```"#
            } else {
                r#"{"is_same_person":true,"confidence":88,"reason":"Matching surname and employer domain"}"#
            };
            let body = serde_json::json!({
                "choices": [{
                    "message": { "content": content }
                }]
            })
            .to_string();
            return (200, "application/json".to_owned(), body, Vec::new());
        }
        (404, "text/plain".to_owned(), String::new(), Vec::new())
    })
    .await?;

    let client = build_local_llm_http_client()?;
    // Non-loopback endpoints are skipped without connecting.
    assert!(
        probe_local_llm_endpoints(
            &client,
            &[(
                LocalLlmRuntimeKind::Custom,
                "https://evil.example.com".to_owned()
            )]
        )
        .await
        .is_none()
    );

    let detected = probe_local_llm_endpoints(&client, &[(LocalLlmRuntimeKind::Ollama, base)])
        .await
        .ok_or("expected local LLM detection")?;
    assert_eq!(detected.display_label(), "Ollama · llama3.2-local");

    let sig = parse_signature_with_local_llm(
        &client,
        &detected,
        "Grace Hopper\nRear Admiral, US Navy\ngrace@navy.example",
    )
    .await?;
    assert_eq!(sig.first_name.as_deref(), Some("Grace"));
    assert_eq!(sig.company.as_deref(), Some("US Navy"));
    assert_eq!(sig.emails.len(), 1);
    assert_eq!(sig.phones.len(), 1);

    let left = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "Grace".to_owned(),
        last_name: "Hopper".to_owned(),
        company: Some("US Navy".to_owned()),
        ..CanonicalContact::default()
    };
    let right = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "G.".to_owned(),
        last_name: "Hopper".to_owned(),
        company: Some("United States Navy".to_owned()),
        ..CanonicalContact::default()
    };
    let verdict = adjudicate_borderline_duplicate(&client, &detected, &left, &right).await?;
    assert!(verdict.is_same_person);
    assert_eq!(verdict.confidence, 88);
    assert!(verdict.reason.contains("Matching surname"));
    Ok(())
}

#[tokio::test]
async fn updater_fetches_release_selects_asset_and_verifies_sha256()
-> Result<(), Box<dyn std::error::Error>> {
    use contactscraft_sync::{
        ReleaseAsset, TargetPlatform, build_updater_http_client, download_and_verify_release_asset,
        fetch_expected_sha256, fetch_latest_release_info, parse_sha256_manifest,
        select_platform_asset,
    };
    use sha2::{Digest, Sha256};

    let payload = b"fake-installer-binary-content";
    let expected_hash = hex::encode(Sha256::digest(payload));
    let manifest = format!(
        "{expected_hash}  ContactsCraft-9.9.9-macos.dmg\n\
         aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa *ContactsCraft-9.9.9-windows.zip\n"
    );
    assert_eq!(
        parse_sha256_manifest(&manifest, "ContactsCraft-9.9.9-macos.dmg").as_deref(),
        Some(expected_hash.as_str())
    );
    assert_eq!(
        parse_sha256_manifest(&manifest, "ContactsCraft-9.9.9-windows.zip").as_deref(),
        Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
    );

    let (base, _seen) = spawn_mock_server({
        let manifest = manifest.clone();
        move |method, path| {
            if method == "GET" && path == "/repos/TheronSmash/ContactsCraft/releases/latest" {
                let body = serde_json::json!({
                    "tag_name": "v9.9.9",
                    "html_url": "https://github.com/TheronSmash/ContactsCraft/releases/tag/v9.9.9",
                    "body": "Bug fixes and polish",
                    "assets": [
                        {
                            "name": "ContactsCraft-9.9.9-macos.dmg",
                            "browser_download_url": "http://127.0.0.1/dmg",
                            "size": 29
                        },
                        {
                            "name": "ContactsCraft-9.9.9-windows.zip",
                            "browser_download_url": "http://127.0.0.1/win",
                            "size": 29
                        },
                        {
                            "name": "ContactsCraft-9.9.9-linux.AppImage",
                            "browser_download_url": "http://127.0.0.1/appimage",
                            "size": 29
                        },
                        {
                            "name": "SHA256SUMS.txt",
                            "browser_download_url": "http://127.0.0.1/sums",
                            "size": 100
                        }
                    ]
                })
                .to_string();
                return (200, "application/json".to_owned(), body, Vec::new());
            }
            if method == "GET" && path == "/sums" {
                return (200, "text/plain".to_owned(), manifest.clone(), Vec::new());
            }
            if method == "GET" && path == "/dmg" {
                return (
                    200,
                    "application/octet-stream".to_owned(),
                    String::from_utf8_lossy(payload).into_owned(),
                    Vec::new(),
                );
            }
            (404, "text/plain".to_owned(), String::new(), Vec::new())
        }
    })
    .await?;

    let client = build_updater_http_client()?;
    let release = fetch_latest_release_info(&client, &base, "TheronSmash/ContactsCraft").await?;
    assert_eq!(release.tag_name, "v9.9.9");
    assert!(release.checksums_url.is_some());
    assert_eq!(
        select_platform_asset(&release, TargetPlatform::MacOs).map(|a| a.name.as_str()),
        Some("ContactsCraft-9.9.9-macos.dmg")
    );
    assert_eq!(
        select_platform_asset(&release, TargetPlatform::Windows).map(|a| a.name.as_str()),
        Some("ContactsCraft-9.9.9-windows.zip")
    );
    assert_eq!(
        select_platform_asset(&release, TargetPlatform::Linux).map(|a| a.name.as_str()),
        Some("ContactsCraft-9.9.9-linux.AppImage")
    );

    let sha = fetch_expected_sha256(
        &client,
        &format!("{base}/sums"),
        "ContactsCraft-9.9.9-macos.dmg",
    )
    .await?
    .ok_or("expected checksum entry")?;

    let temp_dir = std::env::temp_dir().join(format!("cc_updater_it_{}", Uuid::new_v4()));
    let good_asset = ReleaseAsset {
        name: "ContactsCraft-9.9.9-macos.dmg".to_owned(),
        download_url: format!("{base}/dmg"),
        size_bytes: payload.len() as u64,
    };
    let downloaded =
        download_and_verify_release_asset(&client, &good_asset, &temp_dir, Some(&sha)).await?;
    assert!(downloaded.verified_checksum);
    assert_eq!(downloaded.sha256_hex, expected_hash);
    assert!(downloaded.file_path.is_file());

    // Mismatched checksum must fail and remove the staged file.
    let bad_sha = "0000000000000000000000000000000000000000000000000000000000000000";
    assert!(
        download_and_verify_release_asset(&client, &good_asset, &temp_dir, Some(bad_sha))
            .await
            .is_err()
    );
    assert!(!temp_dir.join("ContactsCraft-9.9.9-macos.dmg.part").exists());

    // Path traversal filenames must be rejected.
    let traversal = ReleaseAsset {
        name: "../escape.dmg".to_owned(),
        download_url: format!("{base}/dmg"),
        size_bytes: 0,
    };
    assert!(
        download_and_verify_release_asset(&client, &traversal, &temp_dir, None)
            .await
            .is_err()
    );

    let _ = std::fs::remove_dir_all(&temp_dir);
    Ok(())
}

#[tokio::test]
async fn carddav_push_and_pull_share_canonical_path_remote_id()
-> Result<(), Box<dyn std::error::Error>> {
    let pushed_path = Arc::new(Mutex::new(None::<String>));
    let pushed_path_clone = Arc::clone(&pushed_path);
    let (base, _seen) = spawn_mock_server(move |method, path| {
        if method == "PROPFIND" && (path == "/" || path == "/.well-known/carddav") {
            return (
                207,
                "application/xml".to_owned(),
                r#"<d:multistatus xmlns:d="DAV:"><d:response><d:href>/u1/</d:href><d:propstat><d:prop><d:current-user-principal><d:href>/u1/</d:href></d:current-user-principal></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#.to_owned(),
                Vec::new(),
            );
        }
        if method == "PROPFIND" && path == "/u1/" {
            return (
                207,
                "application/xml".to_owned(),
                r#"<d:multistatus xmlns:d="DAV:" xmlns:card="urn:ietf:params:xml:ns:carddav"><d:response><d:href>/u1/</d:href><d:propstat><d:prop><card:addressbook-home-set><d:href>/u1/books/</d:href></card:addressbook-home-set></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#.to_owned(),
                Vec::new(),
            );
        }
        if method == "PROPFIND" && path == "/u1/books/" {
            return (
                207,
                "application/xml".to_owned(),
                r#"<d:multistatus xmlns:d="DAV:" xmlns:card="urn:ietf:params:xml:ns:carddav"><d:response><d:href>/u1/books/default/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/><card:addressbook/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#.to_owned(),
                Vec::new(),
            );
        }
        if method == "PUT" {
            if let Ok(mut g) = pushed_path_clone.lock() {
                *g = Some(path.clone());
            }
            return (
                201,
                "text/plain".to_owned(),
                String::new(),
                vec![("ETag".to_owned(), "\"etag-1\"".to_owned())],
            );
        }
        if method == "REPORT" {
            let href = pushed_path_clone
                .lock()
                .ok()
                .and_then(|g| g.clone())
                .unwrap_or_else(|| "/u1/books/default/missing.vcf".to_owned());
            let xml = format!(
                r#"<d:multistatus xmlns:d="DAV:" xmlns:card="urn:ietf:params:xml:ns:carddav">
  <d:response>
    <d:href>{href}</d:href>
    <d:status>HTTP/1.1 404 Not Found</d:status>
  </d:response>
</d:multistatus>"#
            );
            return (207, "application/xml".to_owned(), xml, Vec::new());
        }
        (404, "text/plain".to_owned(), "not found".to_owned(), Vec::new())
    })
    .await?;

    let conn = ICloudConnector::new(&base);
    let creds = ProviderCredentials::AppPassword {
        apple_id: "u@example.com".to_owned(),
        app_password: "synthetic-app-password".to_owned(),
    };
    let contact = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "Path".to_owned(),
        last_name: "Matched".to_owned(),
        ..CanonicalContact::default()
    };
    let push_res = conn.push_contact(&creds, &contact, None).await?;
    assert!(
        !push_res.remote_id.starts_with("http"),
        "expected canonical path remote_id, got {}",
        push_res.remote_id
    );
    let pull_res = conn.pull(&creds, None).await?;
    assert_eq!(pull_res.deleted_remote_ids, vec![push_res.remote_id]);
    Ok(())
}

fn make_google_link(remote_id: &str, etag: Option<&str>, read_only: bool) -> ProviderLink {
    ProviderLink {
        provider: ProviderKind::Google,
        remote_id: remote_id.to_owned(),
        etag: etag.map(str::to_owned),
        last_synced_hash: None,
        last_synced_avatar_hash: None,
        last_pushed_photo_hash: None,
        last_pushed_at: None,
        raw_vcard: None,
        read_only,
        read_only_reason: None,
        metadata: BTreeMap::new(),
    }
}

fn make_tombstone(
    provider_ids: BTreeMap<String, String>,
    deleted_provider_ids: BTreeMap<String, String>,
    links: BTreeMap<String, ProviderLink>,
) -> contactscraft_core::DeletedContactTombstone {
    contactscraft_core::DeletedContactTombstone {
        contact_id: Uuid::new_v4().to_string(),
        display_name: None,
        first_name: None,
        last_name: None,
        company: None,
        emails: Vec::new(),
        phones: Vec::new(),
        provider_ids,
        links,
        deleted_provider_ids,
        deleted_at: Utc::now(),
        snapshot: None,
    }
}

#[tokio::test]
async fn google_batch_create_partial_failure_does_not_shift_indices_and_update_surfaces_item_error()
-> Result<(), Box<dyn std::error::Error>> {
    let (base, _seen) = spawn_mock_server(|method, path| {
        if method == "POST" && path == "/people:batchCreateContacts" {
            let body = json!({
                "createdPeople": [
                    { "httpStatusCode": 400, "status": { "code": 3, "message": "invalid field" } },
                    {
                        "httpStatusCode": 200,
                        "person": {
                            "resourceName": "people/second-ok",
                            "metadata": { "sources": [{ "type": "CONTACT", "etag": "etag-2" }] }
                        }
                    }
                ]
            })
            .to_string();
            return (200, "application/json".to_owned(), body, Vec::new());
        }
        if method == "POST" && path == "/people:batchUpdateContacts" {
            let body = json!({
                "updateResult": {
                    "people/fail-1": {
                        "httpStatusCode": 400,
                        "status": { "code": 3, "message": "bad update" }
                    },
                    "people/ok-2": {
                        "httpStatusCode": 200,
                        "person": {
                            "resourceName": "people/ok-2",
                            "metadata": { "sources": [{ "type": "CONTACT", "etag": "etag-ok" }] }
                        }
                    }
                }
            })
            .to_string();
            return (200, "application/json".to_owned(), body, Vec::new());
        }
        (
            404,
            "text/plain".to_owned(),
            "not found".to_owned(),
            Vec::new(),
        )
    })
    .await?;

    let conn = GoogleConnector::new(&base).with_backoff_ms(vec![1]);
    let creds = oauth_creds();

    let c1 = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "First".to_owned(),
        last_name: "Fails".to_owned(),
        ..CanonicalContact::default()
    };
    let c2 = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "Second".to_owned(),
        last_name: "Succeeds".to_owned(),
        ..CanonicalContact::default()
    };
    let create_results = conn
        .push_batch(
            &creds,
            &[
                PushBatchItem {
                    contact: &c1,
                    existing_link: None,
                    group_names: &[],
                },
                PushBatchItem {
                    contact: &c2,
                    existing_link: None,
                    group_names: &[],
                },
            ],
            &[],
        )
        .await;
    assert_eq!(create_results.len(), 2);
    assert!(
        create_results[0].is_err(),
        "first create must fail instead of stealing second contact's resourceName"
    );
    let second_res = create_results[1].as_ref().map_err(|e| e.to_string())?;
    assert_eq!(second_res.remote_id, "people/second-ok");

    let u1 = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "Update".to_owned(),
        last_name: "Fail".to_owned(),
        ..CanonicalContact::default()
    };
    let u2 = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "Update".to_owned(),
        last_name: "Ok".to_owned(),
        ..CanonicalContact::default()
    };
    let l1 = make_google_link("people/fail-1", Some("old-1"), false);
    let l2 = make_google_link("people/ok-2", Some("old-2"), false);
    let update_results = conn
        .push_batch(
            &creds,
            &[
                PushBatchItem {
                    contact: &u1,
                    existing_link: Some(&l1),
                    group_names: &[],
                },
                PushBatchItem {
                    contact: &u2,
                    existing_link: Some(&l2),
                    group_names: &[],
                },
            ],
            &[],
        )
        .await;
    assert_eq!(update_results.len(), 2);
    assert!(update_results[0].is_err());
    let ok2 = update_results[1].as_ref().map_err(|e| e.to_string())?;
    assert_eq!(ok2.etag.as_deref(), Some("etag-ok"));
    Ok(())
}

struct MockDeletePullClient {
    deleted_ids: Vec<String>,
    called_deletes: Arc<Mutex<Vec<String>>>,
}

impl ProviderClient for MockDeletePullClient {
    fn provider(&self) -> ProviderKind {
        ProviderKind::Google
    }

    fn pull<'a>(
        &'a self,
        _creds: &'a ProviderCredentials,
        _sync_token: Option<&'a str>,
    ) -> BoxFuture<'a, Result<PullResult, SyncError>> {
        let deleted_remote_ids = self.deleted_ids.clone();
        Box::pin(async move {
            Ok(PullResult {
                deleted_remote_ids,
                ..PullResult::default()
            })
        })
    }

    fn push<'a>(
        &'a self,
        _creds: &'a ProviderCredentials,
        contact: &'a CanonicalContact,
        existing_link: Option<&'a ProviderLink>,
        _existing_remote: &'a [RemoteContactRecord],
        _group_names: &'a [String],
    ) -> BoxFuture<'a, Result<PushResult, SyncError>> {
        let rid = existing_link
            .map(|l| l.remote_id.clone())
            .unwrap_or_else(|| format!("people/{}", contact.id));
        Box::pin(async move {
            Ok(PushResult {
                remote_id: rid,
                etag: None,
                raw_vcard: None,
                conflict: false,
                synced_avatar_hash: None,
                skipped: false,
                skip_reason: None,
                metadata: BTreeMap::new(),
            })
        })
    }

    fn delete_contact<'a>(
        &'a self,
        _creds: &'a ProviderCredentials,
        remote_id: &'a str,
    ) -> BoxFuture<'a, Result<bool, SyncError>> {
        let called = Arc::clone(&self.called_deletes);
        let rid = remote_id.to_owned();
        Box::pin(async move {
            if let Ok(mut g) = called.lock() {
                g.push(rid);
            }
            Ok(true)
        })
    }
}

#[tokio::test]
async fn hub_mass_deletion_guard_catches_generic_keys_split_batches_and_skips_readonly()
-> Result<(), Box<dyn std::error::Error>> {
    let acc = AccountConfig {
        id: "google-work".to_owned(),
        name: "Work Google".to_owned(),
        provider: ProviderKind::Google,
        enabled: true,
        sync_direction: SyncDirection::TwoWay,
        auto_sync_minutes: 0,
        account_profile: AccountProfile::Work,
        scoped_groups: Vec::new(),
        account_email: None,
        server_url: None,
        carddav_preset: None,
        last_error: None,
    };
    let mut creds = HashMap::new();
    creds.insert(acc.id.clone(), oauth_creds());

    // 1. Generic provider-key ("google") tombstones exceeding threshold must be blocked.
    let mut state_generic = HubState {
        accounts: vec![acc.clone()],
        ..HubState::default()
    };
    for i in 0..=MASS_DELETE_THRESHOLD {
        state_generic.deleted_contacts.push(make_tombstone(
            BTreeMap::from([("google".to_owned(), format!("people/t-{i}"))]),
            BTreeMap::new(),
            BTreeMap::new(),
        ));
    }
    let called = Arc::new(Mutex::new(Vec::new()));
    let mut conns: HashMap<String, Arc<dyn ProviderClient>> = HashMap::new();
    conns.insert(
        acc.id.clone(),
        Arc::new(MockDeletePullClient {
            deleted_ids: Vec::new(),
            called_deletes: Arc::clone(&called),
        }),
    );
    let err = HubSyncEngine::new()
        .sync_with_connectors(
            &mut state_generic,
            &conns,
            &creds,
            SyncRunParams {
                provider_filter: None,
                force: false,
                now: Utc::now(),
            },
        )
        .await;
    assert!(matches!(err, Err(SyncError::MassDeletionBlocked { .. })));
    assert!(called.lock().ok().is_some_and(|v| v.is_empty()));

    // 2. Combined outbound (15) + inbound (15) = 30 > 25 must be blocked.
    let mut state_split = HubState {
        accounts: vec![acc.clone()],
        ..HubState::default()
    };
    for i in 0..15 {
        state_split.deleted_contacts.push(make_tombstone(
            BTreeMap::from([(acc.id.clone(), format!("people/out-{i}"))]),
            BTreeMap::new(),
            BTreeMap::new(),
        ));
    }
    let mut inbound_deleted = Vec::new();
    for i in 0..15 {
        let rid = format!("people/in-{i}");
        inbound_deleted.push(rid.clone());
        state_split.contacts.push(CanonicalContact {
            id: Uuid::new_v4(),
            first_name: format!("In{i}"),
            links: BTreeMap::from([(acc.id.clone(), make_google_link(&rid, None, false))]),
            ..CanonicalContact::default()
        });
    }
    let mut split_conns: HashMap<String, Arc<dyn ProviderClient>> = HashMap::new();
    split_conns.insert(
        acc.id.clone(),
        Arc::new(MockDeletePullClient {
            deleted_ids: inbound_deleted,
            called_deletes: Arc::new(Mutex::new(Vec::new())),
        }),
    );
    let err2 = HubSyncEngine::new()
        .sync_with_connectors(
            &mut state_split,
            &split_conns,
            &creds,
            SyncRunParams {
                provider_filter: None,
                force: false,
                now: Utc::now(),
            },
        )
        .await;
    assert!(matches!(err2, Err(SyncError::MassDeletionBlocked { .. })));

    // 3. Read-only and already-deleted tombstones must NOT be re-deleted.
    let mut state_skip = HubState {
        accounts: vec![acc.clone()],
        deleted_contacts: vec![
            make_tombstone(
                BTreeMap::from([("google".to_owned(), "people/ro".to_owned())]),
                BTreeMap::new(),
                BTreeMap::from([(
                    "google".to_owned(),
                    make_google_link("people/ro", None, true),
                )]),
            ),
            make_tombstone(
                BTreeMap::from([("google".to_owned(), "people/done".to_owned())]),
                BTreeMap::from([(acc.id.clone(), "people/done".to_owned())]),
                BTreeMap::new(),
            ),
        ],
        ..HubState::default()
    };
    let called_skip = Arc::new(Mutex::new(Vec::new()));
    let mut skip_conns: HashMap<String, Arc<dyn ProviderClient>> = HashMap::new();
    skip_conns.insert(
        acc.id.clone(),
        Arc::new(MockDeletePullClient {
            deleted_ids: Vec::new(),
            called_deletes: Arc::clone(&called_skip),
        }),
    );
    HubSyncEngine::new()
        .sync_with_connectors(
            &mut state_skip,
            &skip_conns,
            &creds,
            SyncRunParams {
                provider_filter: None,
                force: false,
                now: Utc::now(),
            },
        )
        .await?;
    assert!(called_skip.lock().ok().is_some_and(|v| v.is_empty()));
    Ok(())
}

#[test]
fn secret_bearing_sync_types_redact_debug_output() {
    let creds = ProviderCredentials::OAuth2 {
        client_id: "cid".to_owned(),
        client_secret: Some("super-secret-client".to_owned()),
        tenant_id: None,
        access_token: "super-secret-access".to_owned(),
        refresh_token: Some("super-secret-refresh".to_owned()),
        expires_at: None,
        email: None,
    };
    let dbg_creds = format!("{creds:?}");
    assert!(!dbg_creds.contains("super-secret-client"));
    assert!(!dbg_creds.contains("super-secret-access"));
    assert!(!dbg_creds.contains("super-secret-refresh"));

    let app_pw = ProviderCredentials::AppPassword {
        apple_id: "a@example.com".to_owned(),
        app_password: "aaaa-bbbb-cccc-dddd".to_owned(),
    };
    assert!(!format!("{app_pw:?}").contains("aaaa-bbbb-cccc-dddd"));

    let api_key = ProviderCredentials::ApiKey {
        key: "sk-secret-key".to_owned(),
    };
    assert!(!format!("{api_key:?}").contains("sk-secret-key"));

    let pkce = PkcePair::generate();
    assert!(!format!("{pkce:?}").contains(&pkce.verifier));

    let byok = contactscraft_sync::ByokSearchConfig {
        provider: contactscraft_core::ByokSearchProvider::Brave,
        api_key: Some("brave-secret-token".to_owned()),
        searxng_url: None,
        brave_base_url: None,
        tinysearch_base_url: None,
    };
    assert!(!format!("{byok:?}").contains("brave-secret-token"));
}

#[tokio::test]
async fn enrichment_domain_metadata_drops_javascript_urls_and_decodes_entities()
-> Result<(), Box<dyn std::error::Error>> {
    let (base, _seen) = spawn_mock_server(|_method, _path| {
        let html = r#"<!doctype html><html><head>
            <title>Alpha &amp; Beta</title>
            <meta property="og:site_name" content="Northstar &quot;Labs&quot;">
            <meta property="og:image" content="javascript:alert(1)">
            <link rel="icon" href="data:image/svg+xml,<svg/>">
        </head></html>"#;
        (200, "text/html".to_owned(), html.to_owned(), Vec::new())
    })
    .await?;

    let client = contactscraft_sync::build_enrichment_http_client()?;
    let meta = contactscraft_sync::fetch_domain_metadata(&client, &base)
        .await?
        .ok_or("expected domain metadata")?;
    assert_eq!(meta.title.as_deref(), Some("Alpha & Beta"));
    assert_eq!(meta.site_name.as_deref(), Some("Northstar \"Labs\""));
    assert!(meta.og_image.is_none());
    assert!(meta.favicon_url.is_none());
    Ok(())
}

#[tokio::test]
async fn carddav_412_surfaces_conflict_when_remote_diverged_from_baseline()
-> Result<(), Box<dyn std::error::Error>> {
    let remote_vcard = "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:22222222-2222-4222-8222-222222222222\r\nFN:Ada RemoteEdit\r\nN:RemoteEdit;Ada;;;\r\nEND:VCARD\r\n";
    let (base, seen) = spawn_mock_server(move |method, _path| {
        if method == "PUT" {
            return (
                412,
                "text/plain".to_owned(),
                "Precondition Failed".to_owned(),
                Vec::new(),
            );
        }
        if method == "GET" {
            return (
                200,
                "text/vcard".to_owned(),
                remote_vcard.to_owned(),
                vec![("ETag".to_owned(), "\"etag-remote-2\"".to_owned())],
            );
        }
        (404, "text/plain".to_owned(), String::new(), Vec::new())
    })
    .await?;

    let connector = ICloudConnector::new(&base).with_addressbook_url(&format!("{base}/book"));
    let creds = ProviderCredentials::AppPassword {
        apple_id: "user@example.com".to_owned(),
        app_password: "synthetic-app-password".to_owned(),
    };
    let baseline_contact = CanonicalContact {
        first_name: "Ada".to_owned(),
        last_name: "Baseline".to_owned(),
        ..CanonicalContact::default()
    };
    let baseline_content_hash = contactscraft_core::compute_contact_content_hash(&baseline_contact);
    let local_contact = CanonicalContact {
        first_name: "Ada".to_owned(),
        last_name: "LocalEdit".to_owned(),
        ..CanonicalContact::default()
    };
    let mut metadata = BTreeMap::new();
    metadata.insert("last_synced_remote_hash".to_owned(), baseline_content_hash);
    let link = ProviderLink {
        provider: ProviderKind::ICloud,
        remote_id: "/book/22222222-2222-4222-8222-222222222222.vcf".to_owned(),
        etag: Some("etag-base-1".to_owned()),
        last_synced_hash: None,
        last_synced_avatar_hash: None,
        last_pushed_photo_hash: None,
        last_pushed_at: None,
        raw_vcard: None,
        read_only: false,
        read_only_reason: None,
        metadata,
    };

    let pushed = connector
        .push_contact(&creds, &local_contact, Some(&link))
        .await?;
    assert!(pushed.conflict);
    assert_eq!(pushed.etag.as_deref(), Some("etag-remote-2"));
    assert!(
        pushed
            .raw_vcard
            .as_deref()
            .is_some_and(|v| v.contains("RemoteEdit"))
    );
    let put_count = seen
        .lock()
        .map_err(|e| e.to_string())?
        .iter()
        .filter(|r| r.starts_with("PUT "))
        .count();
    assert_eq!(put_count, 1);
    Ok(())
}

#[tokio::test]
async fn hub_sync_applies_remote_clears_when_clean_and_preserves_local_on_conflict()
-> Result<(), Box<dyn std::error::Error>> {
    let now = Utc::now();
    let t0 = now - chrono::Duration::hours(2);
    let t1 = now - chrono::Duration::hours(1);

    // Clean contact whose company was cleared remotely.
    let mut clean = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "Clean".to_owned(),
        last_name: "User".to_owned(),
        company: Some("OldCorp".to_owned()),
        updated_at: Some(t0),
        ..CanonicalContact::default()
    };
    let clean_full = contactscraft_core::compute_contact_hash(&clean);
    let clean_content = contactscraft_core::compute_contact_content_hash(&clean);
    let mut clean_meta = BTreeMap::new();
    clean_meta.insert("last_synced_remote_hash".to_owned(), clean_content);
    clean.links.insert(
        "g1".to_owned(),
        ProviderLink {
            provider: ProviderKind::Google,
            remote_id: "people/clean".to_owned(),
            etag: Some("e1".to_owned()),
            last_synced_hash: Some(clean_full),
            last_synced_avatar_hash: None,
            last_pushed_photo_hash: None,
            last_pushed_at: Some(t0),
            raw_vcard: None,
            read_only: false,
            read_only_reason: None,
            metadata: clean_meta,
        },
    );

    // Conflicting contact modified both locally and remotely.
    let mut conf = CanonicalContact {
        id: Uuid::new_v4(),
        first_name: "Conflict".to_owned(),
        last_name: "User".to_owned(),
        company: Some("BaseCorp".to_owned()),
        updated_at: Some(t0),
        ..CanonicalContact::default()
    };
    let conf_full = contactscraft_core::compute_contact_hash(&conf);
    let conf_content = contactscraft_core::compute_contact_content_hash(&conf);
    conf.company = Some("LocalCorp".to_owned());
    conf.updated_at = Some(now - chrono::Duration::minutes(30));
    conf.dirty_providers.push("g1".to_owned());
    let mut conf_meta = BTreeMap::new();
    conf_meta.insert("last_synced_remote_hash".to_owned(), conf_content);
    conf.links.insert(
        "g1".to_owned(),
        ProviderLink {
            provider: ProviderKind::Google,
            remote_id: "people/conf".to_owned(),
            etag: Some("e1".to_owned()),
            last_synced_hash: Some(conf_full),
            last_synced_avatar_hash: None,
            last_pushed_photo_hash: None,
            last_pushed_at: Some(t0),
            raw_vcard: None,
            read_only: false,
            read_only_reason: None,
            metadata: conf_meta,
        },
    );

    let mut state = HubState {
        accounts: vec![AccountConfig {
            id: "g1".to_owned(),
            name: "Google 1".to_owned(),
            provider: ProviderKind::Google,
            enabled: true,
            sync_direction: SyncDirection::PullOnly,
            auto_sync_minutes: 15,
            account_profile: AccountProfile::All,
            scoped_groups: Vec::new(),
            account_email: None,
            server_url: None,
            carddav_preset: None,
            last_error: None,
        }],
        contacts: vec![clean, conf],
        ..HubState::default()
    };
    let mut connectors: HashMap<String, Arc<dyn ProviderClient>> = HashMap::new();
    connectors.insert(
        "g1".to_owned(),
        Arc::new(FlexibleMockClient {
            provider: ProviderKind::Google,
            pull_records: vec![
                RemoteContactRecord {
                    provider: Some(ProviderKind::Google),
                    remote_id: "people/clean".to_owned(),
                    etag: Some("e2".to_owned()),
                    first_name: "Clean".to_owned(),
                    last_name: "User".to_owned(),
                    company: None,
                    updated_at: Some(t1),
                    ..RemoteContactRecord::default()
                },
                RemoteContactRecord {
                    provider: Some(ProviderKind::Google),
                    remote_id: "people/conf".to_owned(),
                    etag: Some("e2".to_owned()),
                    first_name: "Conflict".to_owned(),
                    last_name: "User".to_owned(),
                    company: Some("RemoteCorp".to_owned()),
                    updated_at: Some(now - chrono::Duration::minutes(5)),
                    ..RemoteContactRecord::default()
                },
            ],
            push_response: PushResult {
                remote_id: "unused".to_owned(),
                etag: None,
                raw_vcard: None,
                conflict: false,
                synced_avatar_hash: None,
                skipped: false,
                skip_reason: None,
                metadata: BTreeMap::new(),
            },
            delete_response: true,
            pushes: Arc::new(Mutex::new(Vec::new())),
            deletes: Arc::new(Mutex::new(Vec::new())),
        }),
    );
    let mut creds = HashMap::new();
    creds.insert("g1".to_owned(), oauth_creds());

    let report = HubSyncEngine::new()
        .sync_with_connectors(
            &mut state,
            &connectors,
            &creds,
            SyncRunParams {
                provider_filter: None,
                force: false,
                now,
            },
        )
        .await?;
    assert_eq!(report.conflicts, 1);
    assert!(state.contacts[0].company.is_none());
    assert_eq!(state.contacts[1].company.as_deref(), Some("LocalCorp"));
    assert_eq!(state.pending_conflicts.len(), 1);
    Ok(())
}

#[tokio::test]
async fn oauth_loopback_survives_stray_requests_and_updater_guards_part_files()
-> Result<(), Box<dyn std::error::Error>> {
    let listener = LoopbackOAuthListener::bind_localhost_root().await?;
    let redirect = listener.redirect_uri().to_owned();
    let expected = "good-state".to_owned();
    let handle = tokio::spawn(async move {
        listener
            .wait_for_code(&expected, Duration::from_secs(5))
            .await
    });

    let client = reqwest::Client::new();
    let bad = client
        .get(format!("{redirect}/?state=wrong"))
        .send()
        .await?;
    assert_eq!(bad.status().as_u16(), 400);
    let ok = client
        .get(format!("{redirect}/?code=ok-code&state=good-state"))
        .send()
        .await?;
    assert_eq!(ok.status().as_u16(), 200);
    assert_eq!(handle.await??, "ok-code");

    // Token with no expires_at is not treated as expired.
    let no_exp = ProviderCredentials::OAuth2 {
        client_id: "c".to_owned(),
        client_secret: None,
        tenant_id: None,
        access_token: "tok".to_owned(),
        refresh_token: Some("rt".to_owned()),
        expires_at: None,
        email: None,
    };
    assert!(!no_exp.is_token_expired(Utc::now(), 300));

    // Updater validates repo format and Windows reserved filenames and cleans up .part files.
    let updater_client = contactscraft_sync::build_updater_http_client()?;
    assert!(
        contactscraft_sync::fetch_latest_release_info(
            &updater_client,
            "http://127.0.0.1:1",
            "bad/repo/extra"
        )
        .await
        .is_err()
    );
    let (base, _seen) = spawn_mock_server(|_method, _path| {
        (
            200,
            "application/octet-stream".to_owned(),
            "hello-binary".to_owned(),
            Vec::new(),
        )
    })
    .await?;
    let dir = std::env::temp_dir().join(format!("contactscraft-wave4-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir)?;
    let bad_name_asset = contactscraft_sync::ReleaseAsset {
        name: "CON.exe".to_owned(),
        download_url: format!("{base}/con.exe"),
        size_bytes: 12,
    };
    assert!(
        contactscraft_sync::download_and_verify_release_asset(
            &updater_client,
            &bad_name_asset,
            &dir,
            None
        )
        .await
        .is_err()
    );
    let mismatch_asset = contactscraft_sync::ReleaseAsset {
        name: "app.dmg".to_owned(),
        download_url: format!("{base}/app.dmg"),
        size_bytes: 12,
    };
    let wrong_sha = "0".repeat(64);
    assert!(
        contactscraft_sync::download_and_verify_release_asset(
            &updater_client,
            &mismatch_asset,
            &dir,
            Some(&wrong_sha)
        )
        .await
        .is_err()
    );
    let part_exists = dir.join("app.dmg.part").exists();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!part_exists);
    Ok(())
}
