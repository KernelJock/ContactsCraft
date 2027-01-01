use std::fs;
use std::path::PathBuf;

use contactscraft_vcard::{
    ParsedContact, ParsedEmail, ParsedPhone, ParsedVcardEntry, VcardVersion, embed_vcard_photo,
    extract_addressbook_home_href, extract_principal_href, extract_vcard_photo, is_group_vcard,
    normalize_icloud_uid, parse_carddav_multistatus, parse_csv, parse_signature,
    parse_vcard_entries, parse_vcards, serialize_contact_vcard, serialize_group_vcard,
    stable_group_uuid, write_contacts_csv,
};

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

#[test]
fn parses_sample_contacts_and_group_vcards() -> Result<(), Box<dyn std::error::Error>> {
    let raw = fs::read_to_string(fixture_path("sample_contacts.vcf"))?;
    let entries = parse_vcard_entries(&raw)?;

    let mut contacts = Vec::new();
    let mut groups = Vec::new();
    for entry in entries {
        match entry {
            ParsedVcardEntry::Contact(c) => contacts.push(*c),
            ParsedVcardEntry::Group(g) => groups.push(g),
        }
    }

    assert_eq!(contacts.len(), 2);
    assert_eq!(groups.len(), 1);

    let ada = &contacts[0];
    assert_eq!(ada.first_name, "Ada");
    assert_eq!(ada.last_name, "Lovelace");
    assert_eq!(ada.company.as_deref(), Some("Analytical Engines Ltd"));
    assert_eq!(ada.title.as_deref(), Some("Chief Mathematician"));
    assert_eq!(ada.emails.len(), 1);
    assert_eq!(ada.emails[0].label, "Work");
    assert_eq!(ada.emails[0].email, "ada@example.org");
    assert_eq!(ada.phones.len(), 1);
    assert_eq!(ada.addresses.len(), 1);
    assert_eq!(ada.addresses[0].city.as_deref(), Some("London"));
    assert!(
        ada.notes
            .as_deref()
            .is_some_and(|n| n.contains("folded continuation") && n.contains(", with comma"))
    );
    assert!(ada.photo.is_some());

    let grace = &contacts[1];
    assert_eq!(grace.first_name, "Grace");
    assert_eq!(grace.last_name, "Hopper");
    assert!(
        grace
            .photo
            .as_ref()
            .is_some_and(|p| p.media_type == "image/png")
    );

    let group = &groups[0];
    assert_eq!(group.name, "Engineering Team");
    assert_eq!(group.member_uids.len(), 2);
    assert!(is_group_vcard(&group.raw_vcard));
    Ok(())
}

#[test]
fn vcard_round_trip_and_photo_embed() -> Result<(), Box<dyn std::error::Error>> {
    let raw = fs::read_to_string(fixture_path("sample_contacts.vcf"))?;
    let contacts = parse_vcards(&raw)?;
    let ada = &contacts[0];

    let v3 = serialize_contact_vcard(ada, VcardVersion::V3_0);
    let reparsed_v3 = parse_vcards(&v3)?;
    assert_eq!(reparsed_v3.len(), 1);
    assert_eq!(reparsed_v3[0].first_name, ada.first_name);
    assert_eq!(reparsed_v3[0].emails[0].email, ada.emails[0].email);
    assert_eq!(reparsed_v3[0].notes, ada.notes);

    let v4 = serialize_contact_vcard(ada, VcardVersion::V4_0);
    assert!(v4.contains("VERSION:4.0"));
    assert!(v4.contains("PHOTO:data:"));

    let with_new_photo = embed_vcard_photo(&v3, b"fake-jpeg-bytes");
    let extracted =
        extract_vcard_photo(&with_new_photo).ok_or("expected embedded photo to round-trip")?;
    assert_eq!(extracted.bytes, b"fake-jpeg-bytes");

    let group_vcard = serialize_group_vcard(
        "33333333-3333-4333-8333-333333333333",
        "Core Team",
        &["11111111-1111-4111-8111-111111111111".to_owned()],
    );
    assert!(is_group_vcard(&group_vcard));
    let parsed_group = parse_vcard_entries(&group_vcard)?;
    assert!(matches!(
        parsed_group.first(),
        Some(ParsedVcardEntry::Group(g)) if g.name == "Core Team" && g.member_uids.len() == 1
    ));
    Ok(())
}

#[test]
fn icloud_uid_normalization_is_deterministic_uuidv4() -> Result<(), Box<dyn std::error::Error>> {
    let existing_v4 = "11111111-1111-4111-8111-111111111111";
    assert_eq!(normalize_icloud_uid(Some(existing_v4)), existing_v4);

    let normalized_a = normalize_icloud_uid(Some("legacy-uid-42"));
    let normalized_b = normalize_icloud_uid(Some("legacy-uid-42"));
    assert_eq!(normalized_a, normalized_b);
    let parsed = uuid::Uuid::parse_str(&normalized_a)?;
    assert_eq!(parsed.get_version_num(), 4);

    assert_eq!(
        stable_group_uuid(Some("team-alpha"), "Team Alpha"),
        stable_group_uuid(Some("team-alpha"), "Different Name")
    );
    Ok(())
}

#[test]
fn duplicate_uids_in_single_vcf_are_reassigned() -> Result<(), Box<dyn std::error::Error>> {
    let vcf = "\
BEGIN:VCARD
VERSION:3.0
UID:11111111-1111-4111-8111-111111111111
FN:One Example
EMAIL:one@example.com
END:VCARD
BEGIN:VCARD
VERSION:3.0
UID:11111111-1111-4111-8111-111111111111
FN:Two Example
EMAIL:two@example.com
END:VCARD
";
    let parsed = parse_vcards(vcf)?;
    assert_eq!(parsed.len(), 2);
    assert_ne!(parsed[0].uid, parsed[1].uid);
    Ok(())
}

#[test]
fn carddav_multistatus_and_hostile_dtd_rejection() -> Result<(), Box<dyn std::error::Error>> {
    let xml = fs::read(fixture_path("sample_carddav_multistatus.xml"))?;
    let resources = parse_carddav_multistatus(&xml)?;
    assert_eq!(resources.len(), 2);
    assert!(resources[0].is_addressbook);
    assert_eq!(resources[0].ctag.as_deref(), Some("ctag-synthetic-42"));
    assert_eq!(resources[1].etag.as_deref(), Some("etag-abc-123"));
    assert!(resources[1].address_data.is_some());
    // 404 propstat displayname must be ignored.
    assert!(resources[1].display_name.is_none());

    let discovery_xml = br#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:" xmlns:card="urn:ietf:params:xml:ns:carddav">
  <d:response>
    <d:href>/</d:href>
    <d:propstat>
      <d:prop>
        <d:current-user-principal><d:href>/123/principal/</d:href></d:current-user-principal>
        <card:addressbook-home-set><d:href>/123/carddavhome/</d:href></card:addressbook-home-set>
      </d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
</d:multistatus>"#;
    assert_eq!(
        extract_principal_href(discovery_xml)?.as_deref(),
        Some("/123/principal/")
    );
    assert_eq!(
        extract_addressbook_home_href(discovery_xml)?.as_deref(),
        Some("/123/carddavhome/")
    );

    let hostile = br#"<!DOCTYPE foo [<!ENTITY xxe "boom">]><d:multistatus xmlns:d="DAV:"/>"#;
    assert!(parse_carddav_multistatus(hostile).is_err());
    Ok(())
}

#[test]
fn linkedin_csv_import_and_csv_round_trip() -> Result<(), Box<dyn std::error::Error>> {
    let raw = fs::read_to_string(fixture_path("sample_linkedin_connections.csv"))?;
    let contacts = parse_csv(&raw)?;
    assert_eq!(contacts.len(), 3);
    assert_eq!(contacts[0].first_name, "Elena");
    assert_eq!(contacts[0].last_name, "Rostova");
    assert_eq!(contacts[0].company.as_deref(), Some("Northstar Systems"));
    assert!(contacts[0].groups.contains(&"LinkedIn".to_owned()));
    assert!(
        contacts[0]
            .notes
            .as_deref()
            .is_some_and(|n| n.contains("Connected on LinkedIn: 15 Nov 2024"))
    );
    assert!(contacts[2].emails.is_empty());

    let exported = write_contacts_csv(&contacts);
    let reparsed = parse_csv(&exported)?;
    assert_eq!(reparsed.len(), 3);
    assert_eq!(reparsed[0].emails[0].email, contacts[0].emails[0].email);
    Ok(())
}

#[test]
fn smart_fill_signature_parser_extracts_fields() -> Result<(), Box<dyn std::error::Error>> {
    let sig = "\
Best regards,
Jordan Mercer
VP of Operations | Northwind Dynamics
jordan.mercer@example.com
+1 (415) 555-0192
";
    let parsed = parse_signature(sig);
    assert_eq!(parsed.first_name.as_deref(), Some("Jordan"));
    assert_eq!(parsed.last_name.as_deref(), Some("Mercer"));
    assert_eq!(parsed.title.as_deref(), Some("VP of Operations"));
    assert_eq!(parsed.company.as_deref(), Some("Northwind Dynamics"));
    assert_eq!(parsed.emails.len(), 1);
    assert_eq!(parsed.phones.len(), 1);
    assert_eq!(parsed.phones[0].number, "+14155550192");
    Ok(())
}

#[test]
fn quoted_colon_param_crlf_sanitization_and_csv_single_phone()
-> Result<(), Box<dyn std::error::Error>> {
    // Quoted colon in parameter must not break value splitting.
    let vcf = "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:abc\r\nFN:Quoted Test\r\nN:Test;Quoted;;;\r\nADR;LABEL=\"Home: Apt 4\";TYPE=HOME:;;123 Main St;Austin;TX;78701;USA\r\nEND:VCARD\r\n";
    let parsed = parse_vcards(vcf)?;
    assert_eq!(parsed.len(), 1);
    assert_eq!(
        parsed[0].addresses[0].street.as_deref(),
        Some("123 Main St")
    );

    // Line-injection characters in single-line vCard fields are stripped.
    let mut dirty = ParsedContact {
        uid: Some("uid-1\r\nNOTE:injected".to_owned()),
        first_name: "Safe".to_owned(),
        last_name: "User".to_owned(),
        emails: vec![ParsedEmail {
            label: "Work\r\nX-BAD:1".to_owned(),
            email: "safe@example.org\r\nFN:Evil".to_owned(),
        }],
        phones: vec![ParsedPhone {
            label: "Work".to_owned(),
            number: "415-555-0100".to_owned(),
            country_code: None,
        }],
        ..ParsedContact::default()
    };
    let serialized = serialize_contact_vcard(&dirty, VcardVersion::V3_0);
    assert!(!serialized.contains("\nNOTE:injected"));
    assert!(!serialized.contains("\nFN:Evil"));
    assert!(!serialized.contains("\nX-BAD:1"));

    // Single non-mobile phone must appear only in Phone, not duplicated into Mobile Phone.
    dirty.emails.clear();
    let csv = write_contacts_csv(&[dirty]);
    let data_line = csv.lines().nth(1).ok_or("missing csv row")?;
    let cols: Vec<&str> = data_line.split(',').collect();
    assert_eq!(cols.get(3).copied(), Some("415-555-0100"));
    assert_eq!(cols.get(4).copied(), Some(""));
    Ok(())
}

#[test]
fn vcard_crlf_folding_ablabel_quoted_printable_and_compact_bday()
-> Result<(), Box<dyn std::error::Error>> {
    // 1. CRLF + 75-octet UTF-8-safe folding with multi-byte Unicode and embedded photo.
    let contact = ParsedContact {
        uid: Some("44444444-4444-4444-8444-444444444444".to_owned()),
        first_name: "Jürgen".to_owned(),
        last_name: "Müller".to_owned(),
        notes: Some(
            "Café résumé — 東京 — naïve — über — "
                .repeat(5)
                .trim()
                .to_owned(),
        ),
        photo: Some(contactscraft_vcard::ParsedPhoto {
            bytes: vec![0xAA; 90],
            media_type: "image/jpeg".to_owned(),
        }),
        ..ParsedContact::default()
    };
    let serialized = serialize_contact_vcard(&contact, VcardVersion::V3_0);
    assert!(serialized.contains("\r\n"));
    for physical in serialized.split("\r\n") {
        assert!(
            physical.len() <= 75,
            "physical line exceeded 75 bytes ({}): {physical}",
            physical.len()
        );
    }
    let reparsed = parse_vcards(&serialized)?;
    assert_eq!(reparsed.len(), 1);
    assert_eq!(reparsed[0].first_name, "Jürgen");
    assert_eq!(reparsed[0].notes, contact.notes);
    assert_eq!(reparsed[0].photo.as_ref().map(|p| p.bytes.len()), Some(90));

    // 2. Apple itemN.X-ABLabel binding, QUOTED-PRINTABLE (UTF-8 + soft break + Latin-1),
    //    and compact/timestamp BDAY normalization.
    let tricky = concat!(
        "BEGIN:VCARD\r\n",
        "VERSION:3.0\r\n",
        "N;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:=4D=C3=BCller;=4A=C3=BCrgen;;;\r\n",
        "FN;CHARSET=ISO-8859-1;ENCODING=QUOTED-PRINTABLE:Caf=E9\r\n",
        "NOTE;ENCODING=QUOTED-PRINTABLE:Line1=\r\nContinued\r\n",
        "item1.EMAIL:work@example.org\r\n",
        "item1.X-ABLabel:_$!<Work>!$_\r\n",
        "item2.TEL:+14155550101\r\n",
        "item2.X-ABLabel:Assistant\r\n",
        "item3.ADR:;;77 Studio Way;Berlin;;;DE\r\n",
        "item3.X-ABLabel:Studio\r\n",
        "BDAY:19850322\r\n",
        "END:VCARD\r\n",
        "BEGIN:VCARD\r\n",
        "VERSION:4.0\r\n",
        "FN:Month Day\r\n",
        "BDAY:--0322\r\n",
        "END:VCARD\r\n",
        "BEGIN:VCARD\r\n",
        "VERSION:4.0\r\n",
        "FN:Timestamp Bday\r\n",
        "BDAY:1985-03-22T00:00:00Z\r\n",
        "END:VCARD\r\n",
    );
    let cards = parse_vcards(tricky)?;
    assert_eq!(cards.len(), 3);
    assert_eq!(cards[0].last_name, "Müller");
    assert_eq!(cards[0].first_name, "Jürgen");
    assert_eq!(cards[0].notes.as_deref(), Some("Line1Continued"));
    assert_eq!(cards[0].emails[0].label, "Work");
    assert_eq!(cards[0].phones[0].label, "Assistant");
    assert_eq!(cards[0].addresses[0].label, "Studio");
    assert_eq!(cards[0].birthday.as_deref(), Some("1985-03-22"));
    assert_eq!(cards[1].birthday.as_deref(), Some("--03-22"));
    assert_eq!(cards[2].birthday.as_deref(), Some("1985-03-22"));

    let latin_only = "BEGIN:VCARD\r\nVERSION:2.1\r\nFN;CHARSET=ISO-8859-1;ENCODING=QUOTED-PRINTABLE:Caf=E9\r\nEND:VCARD\r\n";
    let latin_cards = parse_vcards(latin_only)?;
    assert_eq!(latin_cards[0].first_name, "Café");
    Ok(())
}

#[test]
fn linkedin_csv_bom_preamble_url_and_quoted_commas() -> Result<(), Box<dyn std::error::Error>> {
    let raw = concat!(
        "\u{feff}Notes:\n",
        "\"When exporting your connections, some emails may be missing.\"\n",
        "\n",
        "First Name,Last Name,URL,Email Address,Company,Position,Connected On\n",
        "Elena,Rostova,https://www.linkedin.com/in/elena-example,elena@example.org,\"Northstar, Inc.\",\"VP, Product\",15 Nov 2024\n",
        "Priya,Nair,https://www.linkedin.com/in/priya-example,,Kestrel AI,Principal Architect,22 Aug 2024\n",
    );
    let contacts = parse_csv(raw)?;
    assert_eq!(contacts.len(), 2);
    assert_eq!(contacts[0].company.as_deref(), Some("Northstar, Inc."));
    assert_eq!(contacts[0].title.as_deref(), Some("VP, Product"));
    assert!(
        contacts[0]
            .notes
            .as_deref()
            .is_some_and(|n| n.contains("LinkedIn: https://www.linkedin.com/in/elena-example"))
    );
    assert!(contacts[1].emails.is_empty());
    assert!(
        contacts[1]
            .notes
            .as_deref()
            .is_some_and(|n| n.contains("LinkedIn: https://www.linkedin.com/in/priya-example"))
    );
    Ok(())
}

#[test]
fn extended_schema_vcard_round_trip_ics_and_printable_exports()
-> Result<(), Box<dyn std::error::Error>> {
    use contactscraft_vcard::{
        ParsedAddress, ParsedContact, ParsedCustomField, ParsedEmail, ParsedPhone, ParsedRelation,
        ParsedUrl, VcardVersion, parse_vcards, serialize_contact_vcard,
        write_birthdays_anniversaries_ics, write_mailing_labels_html,
        write_printable_contact_list_html,
    };

    let contact = ParsedContact {
        uid: Some("11111111-2222-4333-8444-555555555555".to_owned()),
        first_name: "Sora".to_owned(),
        last_name: "Takahashi".to_owned(),
        nick_name: Some("So".to_owned()),
        pronouns: Some("they/them".to_owned()),
        phonetic_first_name: Some("Soh-rah".to_owned()),
        phonetic_last_name: Some("Tah-kah-hah-shee".to_owned()),
        company: Some("Kestrel Labs".to_owned()),
        title: Some("Staff Engineer".to_owned()),
        emails: vec![ParsedEmail {
            label: "Work".to_owned(),
            email: "sora@example.com".to_owned(),
        }],
        phones: vec![ParsedPhone {
            label: "Mobile".to_owned(),
            number: "+14155550199".to_owned(),
            country_code: Some("US".to_owned()),
        }],
        addresses: vec![ParsedAddress {
            label: "Work".to_owned(),
            street: Some("100 Market St".to_owned()),
            city: Some("San Francisco".to_owned()),
            state: Some("CA".to_owned()),
            zip: Some("94105".to_owned()),
            country: Some("USA".to_owned()),
            formatted: None,
        }],
        birthday: Some("1991-06-14".to_owned()),
        anniversary: Some("2020-09-21".to_owned()),
        urls: vec![ParsedUrl {
            label: "Website".to_owned(),
            url: "https://sora.example.com".to_owned(),
        }],
        relations: vec![ParsedRelation {
            relation: "Manager".to_owned(),
            name: "Elena Rostova".to_owned(),
        }],
        custom_fields: vec![ParsedCustomField {
            label: "Time Zone".to_owned(),
            value: "America/Los_Angeles".to_owned(),
        }],
        extra_vcard_lines: vec![
            "X-SOCIALPROFILE;TYPE=github:https://github.com/sora-example".to_owned(),
        ],
        notes: Some("Synthetic test contact".to_owned()),
        ..ParsedContact::default()
    };

    for ver in [VcardVersion::V3_0, VcardVersion::V4_0] {
        let vcf = serialize_contact_vcard(&contact, ver);
        let reparsed = parse_vcards(&vcf)?;
        assert_eq!(reparsed.len(), 1);
        let back = &reparsed[0];
        assert_eq!(back.pronouns.as_deref(), Some("they/them"));
        assert_eq!(back.phonetic_first_name.as_deref(), Some("Soh-rah"));
        assert_eq!(back.phonetic_last_name.as_deref(), Some("Tah-kah-hah-shee"));
        assert_eq!(back.anniversary.as_deref(), Some("2020-09-21"));
        assert_eq!(back.urls.len(), 1);
        assert_eq!(back.urls[0].url, "https://sora.example.com");
        assert_eq!(back.relations.len(), 1);
        assert_eq!(back.relations[0].name, "Elena Rostova");
        assert_eq!(back.custom_fields.len(), 1);
        assert_eq!(back.custom_fields[0].label, "Time Zone");
        assert_eq!(back.custom_fields[0].value, "America/Los_Angeles");
        assert!(
            back.extra_vcard_lines
                .iter()
                .any(|l| l.contains("X-SOCIALPROFILE"))
        );
    }

    let ics = write_birthdays_anniversaries_ics(std::slice::from_ref(&contact));
    assert!(ics.contains("BEGIN:VCALENDAR"));
    assert!(ics.contains("DTSTART;VALUE=DATE:19910614"));
    assert!(ics.contains("DTSTART;VALUE=DATE:20200921"));
    assert!(ics.contains("RRULE:FREQ=YEARLY"));

    let list_html = write_printable_contact_list_html(std::slice::from_ref(&contact), "Test List");
    assert!(list_html.contains("Sora Takahashi"));
    assert!(list_html.contains("Kestrel Labs"));

    let labels_html = write_mailing_labels_html(std::slice::from_ref(&contact));
    assert!(labels_html.contains("100 Market St"));
    assert!(labels_html.contains("San Francisco, CA 94105"));
    Ok(())
}

fn assert_vcard_lines_folded_and_round_tripped(
    contacts: &[ParsedContact],
) -> Result<(), Box<dyn std::error::Error>> {
    for ver in [VcardVersion::V3_0, VcardVersion::V4_0] {
        for original in contacts {
            let serialized = serialize_contact_vcard(original, ver);
            for physical in serialized.split("\r\n") {
                assert!(
                    physical.len() <= 75,
                    "physical line exceeded 75 bytes ({}): {physical}",
                    physical.len()
                );
            }
            let reparsed = parse_vcards(&serialized)?;
            assert_eq!(reparsed.len(), 1);
            let back = &reparsed[0];
            assert_eq!(back.first_name, original.first_name);
            assert_eq!(back.last_name, original.last_name);
            assert_eq!(back.phones[0].number, original.phones[0].number);
            assert_eq!(back.addresses[0].street, original.addresses[0].street);
            assert_eq!(back.notes, original.notes);
            assert_eq!(back.extra_vcard_lines, original.extra_vcard_lines);
        }
    }
    Ok(())
}

fn assert_cjk_ablabel_contact(taro: &ParsedContact) {
    assert_eq!(taro.last_name, "田中");
    assert_eq!(taro.first_name, "太郎");
    assert_eq!(taro.phonetic_last_name.as_deref(), Some("タナカ"));
    assert_eq!(taro.phonetic_first_name.as_deref(), Some("タロウ"));
    assert_eq!(taro.emails[0].label, "Work");
    assert_eq!(taro.phones[0].number, "+81355550199");
    assert_eq!(taro.phones[0].label, "Direct Line");
    assert_eq!(taro.addresses[0].label, "Tokyo Office");
    assert!(
        taro.addresses[0]
            .street
            .as_deref()
            .is_some_and(|s| s.contains('\n') && s.contains("渋谷区桜丘町1-2"))
    );
    assert_eq!(taro.urls[0].label, "HomePage");
    assert_eq!(taro.relations[0].relation, "Spouse");
    assert!(
        taro.notes
            .as_deref()
            .is_some_and(|n| n.contains("🚀") && n.contains("👨\u{200d}👩\u{200d}👧\u{200d}👦"))
    );
    assert!(
        taro.notes
            .as_deref()
            .is_some_and(|n| n.contains('\n') && n.contains(',') && n.contains(';'))
    );
    assert!(
        taro.extra_vcard_lines
            .iter()
            .any(|l| l.starts_with("X-SOCIALPROFILE;"))
    );
    assert!(
        taro.extra_vcard_lines
            .iter()
            .any(|l| l == "X-SIGNAL-UUID:11111111-aaaa-4bbb-8ccc-222222222222")
    );
    assert!(
        taro.extra_vcard_lines
            .iter()
            .any(|l| l == "X-CUSTOM-SYNC-META:synthetic-v1")
    );
}

#[test]
fn golden_vcard_v3_international_round_trip() -> Result<(), Box<dyn std::error::Error>> {
    let raw = fs::read_to_string(fixture_path("golden_vcard_v3_international.vcf"))?;
    let contacts = parse_vcards(&raw)?;
    assert_eq!(contacts.len(), 3);

    assert_cjk_ablabel_contact(&contacts[0]);

    let ahmed = &contacts[1];
    assert_eq!(ahmed.first_name, "أحمد");
    assert_eq!(ahmed.last_name, "المنصور");
    assert_eq!(ahmed.phones[0].number, "+971505550142");
    assert!(
        ahmed.addresses[0]
            .street
            .as_deref()
            .is_some_and(|s| s.contains('\n'))
    );

    let noa = &contacts[2];
    assert_eq!(noa.first_name, "נועה");
    assert_eq!(noa.last_name, "כהן");
    assert_eq!(noa.phones[0].number, "+972505550188");
    assert!(
        noa.extra_vcard_lines
            .iter()
            .any(|l| l == "X-DEPT-CODE:IL-042")
    );

    assert_vcard_lines_folded_and_round_tripped(&contacts)
}

#[test]
fn golden_vcard_v4_extended_and_sync_collection() -> Result<(), Box<dyn std::error::Error>> {
    use contactscraft_vcard::parse_carddav_multistatus_full;

    let raw = fs::read_to_string(fixture_path("golden_vcard_v4_extended.vcf"))?;
    let contacts = parse_vcards(&raw)?;
    assert_eq!(contacts.len(), 1);
    let clara = &contacts[0];
    assert_eq!(clara.birthday.as_deref(), Some("--03-22"));
    assert_eq!(clara.anniversary.as_deref(), Some("2019-06-15"));
    assert_eq!(clara.relations[0].name, "Elena Rostova");
    assert_eq!(clara.phones.len(), 2);
    assert!(
        clara.addresses[0]
            .street
            .as_deref()
            .is_some_and(|s| s.contains('\n') && s.contains(',') && s.contains(';'))
    );
    assert!(clara.notes.as_deref().is_some_and(|n| n.contains("🎨")));
    assert!(
        clara
            .extra_vcard_lines
            .iter()
            .any(|l| l == "X-MATRIX-ID:@clara:example.org")
    );

    for ver in [VcardVersion::V4_0, VcardVersion::V3_0] {
        let serialized = serialize_contact_vcard(clara, ver);
        for physical in serialized.split("\r\n") {
            assert!(
                physical.len() <= 75,
                "physical line exceeded 75 bytes ({}): {physical}",
                physical.len()
            );
        }
        let back = &parse_vcards(&serialized)?[0];
        assert_eq!(back.birthday, clara.birthday);
        assert_eq!(back.anniversary, clara.anniversary);
        assert_eq!(back.addresses[0].street, clara.addresses[0].street);
        assert_eq!(back.notes, clara.notes);
        assert_eq!(back.extra_vcard_lines, clara.extra_vcard_lines);
    }

    let xml = fs::read(fixture_path("golden_carddav_sync_collection.xml"))?;
    let ms = parse_carddav_multistatus_full(&xml)?;
    assert_eq!(ms.sync_token.as_deref(), Some("http://sabre.io/ns/sync/42"));
    assert_eq!(ms.deleted_hrefs.len(), 1);
    assert!(ms.deleted_hrefs[0].ends_with("nc-deleted-2.vcf"));
    assert_eq!(ms.resources.len(), 1);
    assert_eq!(ms.resources[0].etag.as_deref(), Some("etag-nc-7"));
    let vcf = ms.resources[0]
        .address_data
        .as_deref()
        .ok_or("missing embedded address-data")?;
    let nc_contacts = parse_vcards(vcf)?;
    assert_eq!(nc_contacts.len(), 1);
    assert_eq!(
        nc_contacts[0].groups,
        vec!["Leadership".to_owned(), "Investors".to_owned()]
    );
    Ok(())
}

#[test]
fn ics_rejects_multibyte_month_day_without_panicking() {
    use contactscraft_vcard::{ParsedContact, write_birthdays_anniversaries_ics};

    let contacts = vec![
        ParsedContact {
            first_name: "Emoji".to_owned(),
            birthday: Some("--😀".to_owned()),
            anniversary: Some("--a€".to_owned()),
            ..ParsedContact::default()
        },
        ParsedContact {
            first_name: "Han".to_owned(),
            birthday: Some("--漢a".to_owned()),
            ..ParsedContact::default()
        },
    ];
    let ics = write_birthdays_anniversaries_ics(&contacts);
    assert!(!ics.contains("BEGIN:VEVENT"));
}

#[test]
fn ics_strips_crlf_from_uid_and_csv_neutralizes_spreadsheet_formulas() {
    use contactscraft_vcard::{
        ParsedContact, ParsedPhone, write_birthdays_anniversaries_ics, write_contacts_csv,
    };

    let evil_ics = write_birthdays_anniversaries_ics(&[ParsedContact {
        uid: Some("abc\r\nSUMMARY:Injected".to_owned()),
        first_name: "Safe".to_owned(),
        birthday: Some("1990-05-10".to_owned()),
        ..ParsedContact::default()
    }]);
    assert!(!evil_ics.contains("\r\nSUMMARY:Injected"));

    let csv = write_contacts_csv(&[ParsedContact {
        first_name: "=cmd|' /C calc'!A0".to_owned(),
        last_name: "+evil".to_owned(),
        company: Some("@SUM(1,1)".to_owned()),
        phones: vec![ParsedPhone {
            label: "Mobile".to_owned(),
            number: "+14155550100".to_owned(),
            country_code: None,
        }],
        ..ParsedContact::default()
    }]);
    assert!(csv.contains("'=cmd|' /C calc'!A0"));
    assert!(csv.contains("'+evil"));
    assert!(csv.contains("'@SUM(1,1)"));
    // Phone numbers may legitimately keep leading '+' E.164 prefix.
    assert!(csv.contains("+14155550100"));
}

#[test]
fn wave5_vcard_ics_csv_and_signature_edge_cases() -> Result<(), Box<dyn std::error::Error>> {
    use contactscraft_vcard::{
        ParsedAddress, ParsedContact, VcardVersion, embed_vcard_photo, parse_csv, parse_signature,
        serialize_contact_vcard, write_birthdays_anniversaries_ics,
    };

    // Quote-aware params + formatted-only address round-trip + v4.0 photo embed.
    let quoted = "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Quote Test\r\nEMAIL;TYPE=\"work,internet\":q@example.org\r\nEND:VCARD\r\n";
    let parsed_q = parse_vcards(quoted)?;
    assert_eq!(parsed_q[0].emails[0].label, "Work");

    let addr_only = ParsedContact {
        first_name: "Addr".to_owned(),
        addresses: vec![ParsedAddress {
            label: "Home".to_owned(),
            street: None,
            city: None,
            state: None,
            zip: None,
            country: None,
            formatted: Some("100 Main St, Example City".to_owned()),
        }],
        ..ParsedContact::default()
    };
    let vc = serialize_contact_vcard(&addr_only, VcardVersion::V3_0);
    let reparsed = parse_vcards(&vc)?;
    assert_eq!(reparsed[0].addresses.len(), 1);

    let v4_photo = embed_vcard_photo(
        "BEGIN:VCARD\r\nVERSION:4.0\r\nFN:V4\r\nEND:VCARD\r\n",
        b"jpg",
    );
    assert!(v4_photo.contains("PHOTO:data:image/jpeg;base64,"));

    // ICS unique UIDs when uid == None, DTSTAMP emitted, invalid date 2020-02-31 rejected.
    let ics = write_birthdays_anniversaries_ics(&[
        ParsedContact {
            first_name: "One".to_owned(),
            birthday: Some("1991-03-04".to_owned()),
            ..ParsedContact::default()
        },
        ParsedContact {
            first_name: "Two".to_owned(),
            birthday: Some("1992-03-04".to_owned()),
            ..ParsedContact::default()
        },
        ParsedContact {
            first_name: "Invalid".to_owned(),
            birthday: Some("2020-02-31".to_owned()),
            ..ParsedContact::default()
        },
    ]);
    assert!(ics.contains("DTSTAMP:"));
    assert!(ics.contains("UID:bday-contact-0-one@contactscraft.local"));
    assert!(ics.contains("UID:bday-contact-1-two@contactscraft.local"));
    assert!(!ics.contains("Invalid's Birthday"));

    // CSV must not treat "Hotel" or "Intel" as phone columns.
    let csv = "First Name,Last Name,Hotel,Intel\nAda,Lovelace,Grand,Note1\n";
    let rows = parse_csv(csv)?;
    assert_eq!(rows.len(), 1);
    assert!(rows[0].phones.is_empty());

    // Signature parser accepts non-ASCII uppercase names.
    let sig = parse_signature("Best,\nÉlodie Martin\nEngineer at Northstar");
    assert_eq!(sig.first_name.as_deref(), Some("Élodie"));
    Ok(())
}

#[test]
fn vcard_label_and_adr_label_param_round_trip() -> Result<(), Box<dyn std::error::Error>> {
    let raw = "\
BEGIN:VCARD\r\n\
VERSION:3.0\r\n\
FN:Alice Label\r\n\
ADR;TYPE=HOME:;;;;;;\r\n\
LABEL;TYPE=HOME:123 Synthetic Way\\nSpringfield\\, IL 62701\r\n\
ADR;TYPE=WORK;LABEL=\"456 Office Blvd, Austin, TX 78701\":;;;;;;\r\n\
END:VCARD\r\n";
    let parsed = parse_vcards(raw)?;
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].addresses.len(), 2);
    assert!(parsed[0].addresses.iter().any(|a| {
        a.formatted
            .as_deref()
            .is_some_and(|f| f.contains("123 Synthetic Way"))
    }));
    assert!(parsed[0].addresses.iter().any(|a| {
        a.formatted
            .as_deref()
            .is_some_and(|f| f.contains("456 Office Blvd"))
    }));
    let emitted = serialize_contact_vcard(&parsed[0], VcardVersion::V3_0);
    assert!(emitted.contains("123 Synthetic Way"));
    assert!(emitted.contains("456 Office Blvd"));
    Ok(())
}
