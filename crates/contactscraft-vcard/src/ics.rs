//! Pure-Rust RFC 5545 iCalendar (`.ics`) exporter for contact birthdays and anniversaries.

use crate::types::ParsedContact;

fn escape_ics_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            _ => out.push(ch),
        }
    }
    out
}

fn is_valid_calendar_date(year: u32, month: u32, day: u32) -> bool {
    if !(1..=12).contains(&month) || day == 0 {
        return false;
    }
    let is_leap = (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap => 29,
        2 => 28,
        _ => 0,
    };
    day <= max_day
}

fn fold_ics_line(line: &str) -> String {
    const MAX_OCTETS: usize = 75;
    if line.len() <= MAX_OCTETS {
        return line.to_owned();
    }
    let mut out = String::with_capacity(line.len() + 8);
    let mut col = 0usize;
    for ch in line.chars() {
        let width = ch.len_utf8();
        if col > 0 && col + width > MAX_OCTETS {
            out.push_str("\r\n ");
            col = 1;
        }
        out.push(ch);
        col += width;
    }
    out
}

/// Parse `YYYY-MM-DD`, `--MM-DD`, `YYYYMMDD`, or `--MMDD` into `(year_or_2000, month, day)`.
fn parse_month_day(raw: &str) -> Option<(u32, u32, u32)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix("--") {
        let parts: Vec<&str> = if rest.contains('-') {
            rest.split('-').collect()
        } else if rest.len() == 4 && rest.bytes().all(|b| b.is_ascii_digit()) {
            vec![&rest[..2], &rest[2..4]]
        } else {
            return None;
        };
        if parts.len() == 2 {
            let m: u32 = parts[0].parse().ok()?;
            let d: u32 = parts[1].parse().ok()?;
            if is_valid_calendar_date(2000, m, d) {
                return Some((2000, m, d));
            }
        }
        return None;
    }
    let date_only = trimmed
        .split_once('T')
        .or_else(|| trimmed.split_once('t'))
        .map_or(trimmed, |(d, _)| d)
        .trim();
    let (y, m, d) = if date_only.len() == 8 && date_only.bytes().all(|b| b.is_ascii_digit()) {
        (
            date_only[..4].parse::<u32>().ok()?,
            date_only[4..6].parse::<u32>().ok()?,
            date_only[6..8].parse::<u32>().ok()?,
        )
    } else {
        let mut parts = date_only.split('-');
        let y = parts.next()?.parse::<u32>().ok()?;
        let m = parts.next()?.parse::<u32>().ok()?;
        let d = parts.next()?.parse::<u32>().ok()?;
        (y, m, d)
    };
    if (1900..=2999).contains(&y) && is_valid_calendar_date(y, m, d) {
        Some((y, m, d))
    } else {
        None
    }
}

fn contact_label(contact: &ParsedContact) -> String {
    let full = format!("{} {}", contact.first_name.trim(), contact.last_name.trim())
        .trim()
        .to_owned();
    if !full.is_empty() {
        return full;
    }
    contact
        .emails
        .first()
        .map(|e| e.email.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Contact".to_owned())
}

fn push_annual_event(
    lines: &mut Vec<String>,
    uid_prefix: &str,
    contact: &ParsedContact,
    fallback_idx: usize,
    kind: &str,
    raw_date: &str,
) {
    let Some((y, m, d)) = parse_month_day(raw_date) else {
        return;
    };
    let name = contact_label(contact);
    let base_uid: String = contact
        .uid
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().filter(|ch| !ch.is_control()).collect())
        .filter(|s: &String| !s.is_empty())
        .unwrap_or_else(|| {
            let slug: String = name
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .take(24)
                .collect::<String>()
                .to_ascii_lowercase();
            format!("contact-{fallback_idx}-{slug}")
        });
    let date_str = format!("{y:04}{m:02}{d:02}");
    lines.push("BEGIN:VEVENT".to_owned());
    lines.push(format!("UID:{uid_prefix}-{base_uid}@contactscraft.local"));
    lines.push(format!("DTSTAMP:{date_str}T000000Z"));
    lines.push(format!("DTSTART;VALUE=DATE:{date_str}"));
    lines.push("RRULE:FREQ=YEARLY".to_owned());
    lines.push(format!(
        "SUMMARY:{}",
        escape_ics_text(&format!("{name}'s {kind}"))
    ));
    if let Some(company) = contact.company.as_deref().filter(|s| !s.trim().is_empty()) {
        lines.push(format!(
            "DESCRIPTION:{}",
            escape_ics_text(&format!("{name} ({company}) — {kind}: {raw_date}"))
        ));
    }
    lines.push("TRANSP:TRANSPARENT".to_owned());
    lines.push("END:VEVENT".to_owned());
}

/// Generate an RFC 5545 `.ics` calendar containing yearly recurring Birthday and Anniversary
/// events for all contacts with valid dates.
#[must_use]
pub fn write_birthdays_anniversaries_ics(contacts: &[ParsedContact]) -> String {
    let mut lines = vec![
        "BEGIN:VCALENDAR".to_owned(),
        "VERSION:2.0".to_owned(),
        "PRODID:-//ContactsCraft//Birthdays & Anniversaries//EN".to_owned(),
        "CALSCALE:GREGORIAN".to_owned(),
        "X-WR-CALNAME:ContactsCraft Birthdays & Anniversaries".to_owned(),
    ];
    for (idx, contact) in contacts.iter().enumerate() {
        if let Some(bday) = contact.birthday.as_deref() {
            push_annual_event(&mut lines, "bday", contact, idx, "Birthday", bday);
        }
        if let Some(anniv) = contact.anniversary.as_deref() {
            push_annual_event(&mut lines, "anniv", contact, idx, "Anniversary", anniv);
        }
    }
    lines.push("END:VCALENDAR".to_owned());
    let mut out = lines
        .iter()
        .map(|l| fold_ics_line(l))
        .collect::<Vec<_>>()
        .join("\r\n");
    out.push_str("\r\n");
    out
}
