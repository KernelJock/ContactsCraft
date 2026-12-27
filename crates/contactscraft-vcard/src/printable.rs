//! Pure-Rust print-ready HTML exporters for Contact Lists and Mailing Labels.

use crate::types::{ParsedAddress, ParsedContact};

fn escape_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn display_name(c: &ParsedContact) -> String {
    let full = format!("{} {}", c.first_name.trim(), c.last_name.trim())
        .trim()
        .to_owned();
    if !full.is_empty() {
        return full;
    }
    c.company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| c.emails.first().map(|e| e.email.clone()))
        .unwrap_or_else(|| "Unnamed".to_owned())
}

fn format_address_lines(addr: &ParsedAddress) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(street) = addr
        .street
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        for part in street.lines() {
            let p = part.trim();
            if !p.is_empty() {
                lines.push(p.to_owned());
            }
        }
    }
    let city_state = [addr.city.as_deref(), addr.state.as_deref()]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    let city_line = [
        city_state.as_str(),
        addr.zip.as_deref().unwrap_or("").trim(),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" ");
    if !city_line.is_empty() {
        lines.push(city_line);
    }
    if let Some(country) = addr
        .country
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        lines.push(country.to_owned());
    }
    if lines.is_empty()
        && let Some(fmt) = addr
            .formatted
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        lines.push(fmt.to_owned());
    }
    lines
}

/// Render a clean, print-ready HTML contact directory table (`@media print` styled).
#[must_use]
pub fn write_printable_contact_list_html(contacts: &[ParsedContact], title: &str) -> String {
    let mut rows = String::new();
    for c in contacts {
        let name = escape_html(&display_name(c));
        let org = [c.title.as_deref(), c.company.as_deref()]
            .into_iter()
            .flatten()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        let emails = c
            .emails
            .iter()
            .map(|e| escape_html(e.email.trim()))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("<br>");
        let phones = c
            .phones
            .iter()
            .map(|p| escape_html(p.number.trim()))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("<br>");
        let addr = c
            .addresses
            .first()
            .map(|a| {
                format_address_lines(a)
                    .into_iter()
                    .map(|l| escape_html(&l))
                    .collect::<Vec<_>>()
                    .join("<br>")
            })
            .unwrap_or_default();
        rows.push_str(&format!(
            "<tr><td><strong>{name}</strong>{}</td><td>{emails}</td><td>{phones}</td><td>{addr}</td></tr>\n",
            if org.is_empty() {
                String::new()
            } else {
                format!("<div class=\"sub\">{}</div>", escape_html(&org))
            }
        ));
    }

    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<title>{}</title>\n\
<style>\n\
  @page {{ margin: 0.6in; }}\n\
  body {{ font-family: -apple-system, BlinkMacSystemFont, \"Segoe UI\", sans-serif; color: #111827; margin: 24px; }}\n\
  h1 {{ font-size: 20px; margin: 0 0 4px 0; }}\n\
  .meta {{ font-size: 12px; color: #6b7280; margin-bottom: 16px; }}\n\
  table {{ width: 100%; border-collapse: collapse; font-size: 12px; }}\n\
  th, td {{ text-align: left; vertical-align: top; padding: 7px 8px; border-bottom: 1px solid #e5e7eb; }}\n\
  th {{ font-size: 11px; text-transform: uppercase; letter-spacing: 0.04em; color: #4b5563; background: #f9fafb; }}\n\
  tr {{ break-inside: avoid; }}\n\
  .sub {{ font-size: 11px; color: #6b7280; margin-top: 2px; }}\n\
</style>\n</head>\n<body>\n<h1>{}</h1>\n<div class=\"meta\">{} contact(s) · Exported from ContactsCraft</div>\n\
<table>\n<thead><tr><th>Name &amp; Company</th><th>Email</th><th>Phone</th><th>Address</th></tr></thead>\n\
<tbody>\n{rows}</tbody>\n</table>\n</body>\n</html>\n",
        escape_html(title),
        escape_html(title),
        contacts.len()
    )
}

/// Render a 3-column print-ready HTML mailing labels sheet (Avery 5160-compatible grid)
/// containing every contact with a postal address.
#[must_use]
pub fn write_mailing_labels_html(contacts: &[ParsedContact]) -> String {
    let mut cards = String::new();
    let mut count = 0usize;
    for c in contacts {
        let Some(addr) = c.addresses.first() else {
            continue;
        };
        let addr_lines = format_address_lines(addr);
        if addr_lines.is_empty() {
            continue;
        }
        count += 1;
        let name = escape_html(&display_name(c));
        let company = c
            .company
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("<div>{}</div>", escape_html(s)))
            .unwrap_or_default();
        let body = addr_lines
            .into_iter()
            .map(|l| format!("<div>{}</div>", escape_html(&l)))
            .collect::<String>();
        cards.push_str(&format!(
            "<div class=\"label\"><div class=\"name\">{name}</div>{company}{body}</div>\n"
        ));
    }

    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<title>ContactsCraft Mailing Labels</title>\n\
<style>\n\
  @page {{ size: letter; margin: 0.5in 0.19in; }}\n\
  body {{ font-family: -apple-system, BlinkMacSystemFont, \"Segoe UI\", sans-serif; color: #111827; margin: 16px; }}\n\
  .header {{ font-size: 12px; color: #6b7280; margin-bottom: 12px; }}\n\
  @media print {{ .header {{ display: none; }} body {{ margin: 0; }} }}\n\
  .grid {{ display: grid; grid-template-columns: repeat(3, 1fr); gap: 0.12in; }}\n\
  .label {{ border: 1px dashed #d1d5db; border-radius: 4px; padding: 10px 12px; min-height: 0.85in; font-size: 11px; line-height: 1.35; break-inside: avoid; }}\n\
  @media print {{ .label {{ border: none; }} }}\n\
  .name {{ font-weight: 600; font-size: 12px; margin-bottom: 2px; }}\n\
</style>\n</head>\n<body>\n<div class=\"header\">ContactsCraft Mailing Labels ({count} address(es)) — Use File → Print</div>\n\
<div class=\"grid\">\n{cards}</div>\n</body>\n</html>\n"
    )
}
