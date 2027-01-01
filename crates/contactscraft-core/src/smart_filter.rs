//! Smart Filter rule engine supporting 15 fields, 6 operators, and `all`/`any` match modes.

use std::collections::{BTreeSet, HashMap};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::model::{CanonicalContact, ContactGroup};

/// Filterable contact fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmartFilterField {
    Provider,
    Group,
    Phone,
    Email,
    Company,
    City,
    Region,
    Country,
    Address,
    Notes,
    Name,
    Title,
    Birthday,
    Anniversary,
    Nickname,
    Pronouns,
    Website,
    Relation,
    CustomField,
    Updated,
    Pinned,
}

/// Comparison operators for Smart Filter rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmartFilterOperator {
    Is,
    IsNot,
    Contains,
    NotContains,
    IsEmpty,
    IsNotEmpty,
}

/// Boolean combinator across rules in a Smart Filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MatchMode {
    #[default]
    All,
    Any,
}

/// Single predicate inside a Smart Filter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmartFilterRule {
    pub field: SmartFilterField,
    pub operator: SmartFilterOperator,
    #[serde(default)]
    pub value: String,
}

/// Saved Smart Filter definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmartFilter {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub match_mode: MatchMode,
    #[serde(default)]
    pub rules: Vec<SmartFilterRule>,
}

fn is_truthy(val: &str) -> bool {
    matches!(
        val.trim().to_ascii_lowercase().as_str(),
        "true" | "yes" | "1" | "pinned"
    )
}

fn contact_providers(contact: &CanonicalContact) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    for (k, link) in &contact.links {
        set.insert(link.provider.as_key().to_owned());
        set.insert(k.to_ascii_lowercase());
    }
    for k in contact.source_accounts.keys() {
        set.insert(k.to_ascii_lowercase());
    }
    set
}

fn field_values(
    contact: &CanonicalContact,
    field: SmartFilterField,
    groups: &[ContactGroup],
    group_names: &HashMap<Uuid, &str>,
) -> Vec<String> {
    match field {
        SmartFilterField::Provider => {
            let mut set = contact_providers(contact);
            let distinct_count = contact
                .links
                .values()
                .map(|l| l.provider.as_key())
                .collect::<BTreeSet<_>>()
                .len();
            if distinct_count == 1 {
                set.insert("single_source".to_owned());
            } else if distinct_count > 1 {
                set.insert("multi_source".to_owned());
            }
            set.into_iter().collect()
        }
        SmartFilterField::Group => {
            let mut vals = BTreeSet::new();
            for gid in &contact.groups {
                vals.insert(gid.to_string());
                if let Some(name) = group_names.get(gid) {
                    vals.insert((*name).to_owned());
                }
            }
            for tag in &contact.tags {
                vals.insert(tag.clone());
            }
            for g in groups {
                if g.members.contains(&contact.id) {
                    vals.insert(g.id.to_string());
                    vals.insert(g.name.clone());
                }
            }
            vals.into_iter().collect()
        }
        SmartFilterField::Phone => contact
            .phones
            .iter()
            .map(|p| p.number.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect(),
        SmartFilterField::Email => contact
            .emails
            .iter()
            .map(|e| e.email.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect(),
        SmartFilterField::Company => opt_vec(contact.company.as_deref()),
        SmartFilterField::City => contact
            .addresses
            .iter()
            .filter_map(|a| a.city.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect(),
        SmartFilterField::Region => contact
            .addresses
            .iter()
            .filter_map(|a| a.state.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect(),
        SmartFilterField::Country => contact
            .addresses
            .iter()
            .filter_map(|a| a.country.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect(),
        SmartFilterField::Address => contact
            .addresses
            .iter()
            .filter_map(|a| {
                if let Some(f) = a
                    .formatted
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return Some(f.to_owned());
                }
                let parts: Vec<&str> = [
                    a.street.as_deref(),
                    a.city.as_deref(),
                    a.state.as_deref(),
                    a.zip.as_deref(),
                    a.country.as_deref(),
                ]
                .into_iter()
                .flatten()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
                (!parts.is_empty()).then(|| parts.join(", "))
            })
            .collect(),
        SmartFilterField::Notes => opt_vec(contact.notes.as_deref()),
        SmartFilterField::Name => {
            let full = format!("{} {}", contact.first_name.trim(), contact.last_name.trim())
                .trim()
                .to_owned();
            if full.is_empty() {
                Vec::new()
            } else {
                vec![full]
            }
        }
        SmartFilterField::Title => opt_vec(contact.title.as_deref()),
        SmartFilterField::Birthday => opt_vec(contact.birthday.as_deref()),
        SmartFilterField::Anniversary => opt_vec(contact.anniversary.as_deref()),
        SmartFilterField::Nickname => opt_vec(contact.nick_name.as_deref()),
        SmartFilterField::Pronouns => opt_vec(contact.pronouns.as_deref()),
        SmartFilterField::Website => contact
            .urls
            .iter()
            .map(|u| u.url.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect(),
        SmartFilterField::Relation => contact
            .relations
            .iter()
            .flat_map(|r| [r.relation.trim().to_owned(), r.name.trim().to_owned()])
            .filter(|s| !s.is_empty())
            .collect(),
        SmartFilterField::CustomField => contact
            .custom_fields
            .iter()
            .flat_map(|f| [f.label.trim().to_owned(), f.value.trim().to_owned()])
            .filter(|s| !s.is_empty())
            .collect(),
        SmartFilterField::Updated => contact
            .updated_at
            .map(|dt| vec![dt.format("%Y-%m-%d").to_string()])
            .unwrap_or_default(),
        SmartFilterField::Pinned => vec![if contact.pinned { "true" } else { "false" }.to_owned()],
    }
}

fn opt_vec(opt: Option<&str>) -> Vec<String> {
    opt.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| vec![s.to_owned()])
        .unwrap_or_default()
}

fn matches_rule(
    contact: &CanonicalContact,
    rule: &SmartFilterRule,
    groups: &[ContactGroup],
    group_names: &HashMap<Uuid, &str>,
) -> bool {
    let vals = field_values(contact, rule.field, groups, group_names);
    let needle = rule.value.trim().to_lowercase();

    if rule.field == SmartFilterField::Pinned {
        return match rule.operator {
            SmartFilterOperator::Is => contact.pinned == is_truthy(&needle),
            SmartFilterOperator::IsNot => contact.pinned != is_truthy(&needle),
            SmartFilterOperator::IsNotEmpty => contact.pinned,
            SmartFilterOperator::IsEmpty => !contact.pinned,
            SmartFilterOperator::Contains => {
                vals.iter().any(|v| v.to_lowercase().contains(&needle))
            }
            SmartFilterOperator::NotContains => {
                vals.iter().all(|v| !v.to_lowercase().contains(&needle))
            }
        };
    }

    match rule.operator {
        SmartFilterOperator::IsEmpty => vals.is_empty(),
        SmartFilterOperator::IsNotEmpty => !vals.is_empty(),
        SmartFilterOperator::Is => vals.iter().any(|v| v.to_lowercase() == needle),
        SmartFilterOperator::IsNot => vals.iter().all(|v| v.to_lowercase() != needle),
        SmartFilterOperator::Contains => vals.iter().any(|v| v.to_lowercase().contains(&needle)),
        SmartFilterOperator::NotContains => {
            vals.iter().all(|v| !v.to_lowercase().contains(&needle))
        }
    }
}

/// Evaluate whether a single contact matches a Smart Filter.
#[must_use]
pub fn contact_matches_filter(
    contact: &CanonicalContact,
    filter: &SmartFilter,
    groups: &[ContactGroup],
) -> bool {
    if filter.rules.is_empty() {
        return true;
    }
    let group_names: HashMap<Uuid, &str> = groups.iter().map(|g| (g.id, g.name.as_str())).collect();
    match filter.match_mode {
        MatchMode::All => filter
            .rules
            .iter()
            .all(|rule| matches_rule(contact, rule, groups, &group_names)),
        MatchMode::Any => filter
            .rules
            .iter()
            .any(|rule| matches_rule(contact, rule, groups, &group_names)),
    }
}

/// Return IDs of all contacts matching a Smart Filter.
#[must_use]
pub fn evaluate_smart_filter(
    contacts: &[CanonicalContact],
    filter: &SmartFilter,
    groups: &[ContactGroup],
) -> Vec<Uuid> {
    if filter.rules.is_empty() {
        return contacts.iter().map(|c| c.id).collect();
    }
    let group_names: HashMap<Uuid, &str> = groups.iter().map(|g| (g.id, g.name.as_str())).collect();
    contacts
        .iter()
        .filter(|c| match filter.match_mode {
            MatchMode::All => filter
                .rules
                .iter()
                .all(|rule| matches_rule(c, rule, groups, &group_names)),
            MatchMode::Any => filter
                .rules
                .iter()
                .any(|rule| matches_rule(c, rule, groups, &group_names)),
        })
        .map(|c| c.id)
        .collect()
}
