//! Async sync connectors (Google People API, Apple iCloud CardDAV, Microsoft 365 Graph API),
//! OAuth2 PKCE loopback flow, photo preparation, and 3-way baseline `HubSyncEngine`.

pub mod carddav;
pub mod enrichment;
pub mod google;
pub mod hub;
pub mod icloud;
pub mod local_llm;
pub mod log;
pub mod m365;
pub mod nextcloud;
pub mod oauth;
pub mod photo;
pub mod types;
pub mod updater;

pub use carddav::{CardDavGroupMode, CardDavPreset, GenericCardDavConnector};
pub use enrichment::{
    BRAVE_SEARCH_API_BASE, ByokSearchConfig, DomainMetadata, ENRICHMENT_CACHE_TTL_DAYS,
    EnrichmentCacheEntry, GRAVATAR_API_BASE, GravatarProfile, TINYSEARCH_API_BASE,
    build_enrichment_http_client, build_linkedin_search_query, fetch_byok_search_suggestions,
    fetch_domain_metadata, fetch_gravatar_profile, gravatar_email_hash,
    suggestions_from_domain_metadata, suggestions_from_gravatar,
};
pub use google::{
    GOOGLE_BATCH_CREATE_CHUNK_SIZE, GOOGLE_BATCH_DELETE_CHUNK_SIZE, GOOGLE_BATCH_GET_CHUNK_SIZE,
    GOOGLE_BATCH_UPDATE_CHUNK_SIZE, GOOGLE_PEOPLE_API_BASE, GOOGLE_PERSON_FIELDS, GoogleConnector,
    canonical_to_google_person_payload, extract_google_contact_source_etag,
    extract_google_person_etag, find_existing_google_match, is_system_group_resource,
    person_json_to_record, sanitize_google_contact_metadata,
};
pub use hub::{HubState, HubSyncEngine, SyncRunParams};
pub use icloud::{ICLOUD_CARDDAV_BASE, ICloudConnector};
pub use local_llm::{
    BorderlineDuplicateVerdict, DetectedLocalLlm, LocalLlmRuntimeKind,
    adjudicate_borderline_duplicate, build_local_llm_http_client, detect_local_llm,
    parse_signature_with_local_llm, probe_local_llm_endpoints,
};
pub use log::{SyncLogFn, set_sync_logger};
pub use m365::{
    GRAPH_API_BASE, M365Connector, canonical_to_graph_payload, find_existing_m365_match,
    graph_json_to_record,
};
pub use nextcloud::{
    NextcloudLoginCredentials, NextcloudLoginInit, normalize_nextcloud_server_url,
    poll_nextcloud_login_flow, revoke_nextcloud_app_password, start_nextcloud_login_flow,
};
pub use oauth::{
    LoopbackOAuthListener, PkcePair, TokenExchangeParams, build_google_auth_url,
    build_m365_auth_url, build_oauth_http_client, build_sync_http_client, exchange_oauth_code,
    fetch_latest_github_release, fetch_oauth_email, oauth_token_url, refresh_oauth_token,
};
pub use photo::{
    ICLOUD_MAX_PHOTO_BYTES, M365_JPEG_QUALITY, M365_MAX_PHOTO_DIMENSION, compute_photo_sha256,
    prepare_icloud_photo_jpeg, prepare_m365_photo_jpeg,
};
pub use types::{
    AccountSyncReport, BoxFuture, ProviderClient, ProviderCredentials, PullResult, PushBatchItem,
    PushResult, RemoteContactRecord, RemoteGroupRecord, SyncConflict, SyncConnector,
    SyncCycleReport, SyncError, V1Provider,
};
pub use updater::{
    DownloadedUpdate, GITHUB_API_BASE, GithubReleaseInfo, MAX_UPDATE_DOWNLOAD_BYTES, ReleaseAsset,
    TargetPlatform, build_updater_http_client, download_and_verify_release_asset,
    fetch_expected_sha256, fetch_latest_release_info, parse_sha256_manifest, select_platform_asset,
};
