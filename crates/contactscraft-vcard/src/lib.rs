//! Pure-Rust vCard 3.0/4.0, CardDAV group/XML, CSV/LinkedIn CSV, and Smart Fill primitives.
//!
//! Zero internal workspace dependencies for clean extraction into `storytold/craft-libs`.

pub mod carddav;
pub mod csv_codec;
pub mod ics;
pub mod printable;
pub mod signature;
pub mod types;
pub mod vcard;

pub use carddav::{
    CardDavMultistatus, CardDavResource, extract_addressbook_home_href, extract_principal_href,
    parse_carddav_multistatus, parse_carddav_multistatus_full,
};
pub use csv_codec::{CSV_TEMPLATE_HEADERS, parse_csv, write_contacts_csv};
pub use ics::write_birthdays_anniversaries_ics;
pub use printable::{write_mailing_labels_html, write_printable_contact_list_html};
pub use signature::{ParsedSignature, parse_signature};
pub use types::{
    ParsedAddress, ParsedContact, ParsedCustomField, ParsedEmail, ParsedGroupVcard, ParsedPhone,
    ParsedPhoto, ParsedRelation, ParsedUrl, ParsedVcardEntry, VcardError, VcardVersion,
};
pub use vcard::{
    embed_vcard_photo, escape_vcard_text, extract_vcard_photo, is_group_vcard,
    normalize_icloud_uid, parse_vcard_entries, parse_vcards, serialize_contact_vcard,
    serialize_group_vcard, stable_group_uuid, unescape_vcard_text, unfold_lines,
};
