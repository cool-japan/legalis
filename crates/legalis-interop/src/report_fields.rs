//! What a reporting format requires of its input. An exporter reads each
//! value from the statutes; one that is absent is an error
//! ([`InteropError::missing_field`]) and is never made up.

use crate::{InteropError, InteropResult};
use legalis_core::Statute;

/// Whether `lei` is a Legal Entity Identifier of ISO 17442: eighteen capital
/// letters or digits and two check digits, such that the number that results
/// from writing each letter as 10 to 35 leaves 1 modulo 97 (ISO 7064,
/// MOD 97-10).
pub(crate) fn is_lei(lei: &str) -> bool {
    let bytes = lei.as_bytes();
    bytes.len() == 20
        && bytes
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        && bytes.iter().skip(18).all(u8::is_ascii_digit)
        && lei
            .chars()
            .filter_map(|c| c.to_digit(36))
            .fold(0, |rest, value| {
                (rest * if value < 10 { 10 } else { 100 } + value) % 97
            })
            == 1
}

/// Whether `isin` is an International Securities Identification Number of
/// ISO 6166: two letters, nine letters or digits and the check digit that
/// makes the number (each letter written as 10 to 35) pass the Luhn test.
pub(crate) fn is_isin(isin: &str) -> bool {
    let bytes = isin.as_bytes();
    let digits: Vec<u32> = isin
        .chars()
        .filter_map(|c| c.to_digit(36))
        .flat_map(|value| {
            if value < 10 {
                vec![value]
            } else {
                vec![value / 10, value % 10]
            }
        })
        .collect();
    bytes.len() == 12
        && bytes
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        && bytes.iter().take(2).all(u8::is_ascii_uppercase)
        && bytes.last().is_some_and(u8::is_ascii_digit)
        && digits
            .iter()
            .rev()
            .enumerate()
            .map(|(n, digit)| match digit * 2 {
                _ if n % 2 == 0 => *digit,
                twice if twice > 9 => twice - 9,
                twice => twice,
            })
            .sum::<u32>()
            % 10
            == 0
}

/// The effect parameter `name` as a day of the calendar (`2030-01-31`).
pub(crate) fn day<'s>(statute: &'s Statute, name: &str, text: &'s str) -> InteropResult<&'s str> {
    match calendar_day(text) {
        Some(_) => Ok(text),
        None => Err(invalid(
            statute,
            format!("'{name}' is not a date of the form YYYY-MM-DD: '{text}'"),
        )),
    }
}

/// `text` as a day of the calendar, when it is `YYYY-MM-DD` and nothing else.
pub(crate) fn calendar_day(text: &str) -> Option<chrono::NaiveDate> {
    chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .ok()
        .filter(|day| day.format("%Y-%m-%d").to_string() == text)
}

/// Whether `address` is an `addr-spec` of RFC 5322 (section 3.4.1) without
/// the obsolete forms, comments or folding white space: a `dot-atom` or a
/// quoted string, `@`, and a `dot-atom` or a domain literal.
pub(crate) fn is_email(address: &str) -> bool {
    let atext = |c: char| c.is_ascii_alphanumeric() || "!#$%&'*+-/=?^_`{|}~".contains(c);
    let dot_atom = |text: &str| {
        text.split('.')
            .all(|atom| !atom.is_empty() && atom.chars().all(atext))
    };
    let quoted = |text: &str| {
        let Some(inner) = text.strip_prefix('"').and_then(|t| t.strip_suffix('"')) else {
            return false;
        };
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            let fine = match c {
                '\\' => chars.next().is_some_and(|c| (' '..='~').contains(&c)),
                '"' => false,
                c => (' '..='~').contains(&c),
            };
            if !fine {
                return false;
            }
        }
        true
    };
    let literal = |text: &str| {
        text.strip_prefix('[')
            .and_then(|t| t.strip_suffix(']'))
            .is_some_and(|inner| {
                inner
                    .chars()
                    .all(|c| ('!'..='~').contains(&c) && !"[]\\".contains(c))
            })
    };
    // The length limits of RFC 5321, section 4.5.3.1.
    address.len() <= 254
        && address.rsplit_once('@').is_some_and(|(local, domain)| {
            local.len() <= 64
                && (dot_atom(local) || quoted(local))
                && (dot_atom(domain) || literal(domain))
        })
}

pub(crate) fn invalid(statute: &Statute, message: impl std::fmt::Display) -> InteropError {
    InteropError::ValidationError(format!("statute '{}': {message}", statute.id))
}

/// The effect parameter `name`, which has to be there and say something.
pub(crate) fn need<'s>(statute: &'s Statute, name: &str) -> InteropResult<&'s str> {
    optional(statute, name).ok_or_else(|| {
        InteropError::missing_field(format!(
            "effect parameter '{name}' of statute '{}'",
            statute.id
        ))
    })
}

/// The effect parameter `name`, if it is there and says something.
pub(crate) fn optional<'s>(statute: &'s Statute, name: &str) -> Option<&'s str> {
    statute
        .effect
        .parameters
        .get(name)
        .map(String::as_str)
        .filter(|v| !v.trim().is_empty())
}

/// A value of the document as a whole that may be absent: all statutes that
/// have it agree.
pub(crate) fn agreed(statutes: &[Statute], name: &str) -> InteropResult<Option<String>> {
    let mut found: Option<&str> = None;
    for statute in statutes {
        let Some(value) = optional(statute, name) else {
            continue;
        };
        if found.is_some_and(|before| before != value) {
            return Err(invalid(
                statute,
                format!("'{name}' differs from that of another statute of the report"),
            ));
        }
        found = Some(value);
    }
    Ok(found.map(str::to_string))
}

/// A value of the report as a whole: at least one statute has it, and all
/// that have it agree.
pub(crate) fn of_the_report(statutes: &[Statute], name: &str) -> InteropResult<String> {
    agreed(statutes, name)?.ok_or_else(|| {
        InteropError::missing_field(format!("effect parameter '{name}' of the report"))
    })
}

/// The date from which the document as a whole is in force: that of every
/// statute ([`Statute::temporal_validity`]), or the effect parameter
/// `effective_date` of those that have one. Statutes with different dates
/// have no common one, which [`crate::loss`] reports for each.
pub(crate) fn effective_date(statutes: &[Statute]) -> InteropResult<Option<String>> {
    let mut stated = false;
    let mut dates = Vec::with_capacity(statutes.len());
    for statute in statutes {
        let parameter = optional(statute, "effective_date")
            .map(|text| day(statute, "effective_date", text))
            .transpose()?;
        let own = statute.temporal_validity.effective_date;
        let own = own.map(|date| date.to_string());
        if let (Some(own), Some(parameter)) = (&own, parameter)
            && own != parameter
        {
            return Err(invalid(
                statute,
                format!("its effective date {own} differs from the parameter '{parameter}'"),
            ));
        }
        stated |= own.is_some();
        dates.push(own.or_else(|| parameter.map(str::to_string)));
    }
    if !stated {
        return agreed(statutes, "effective_date");
    }
    let common = dates.first().cloned().flatten();
    Ok(common.filter(|date| dates.iter().all(|own| own.as_ref() == Some(date))))
}

/// The effective date of a document that was read, which has to be a day.
pub(crate) fn effective_day(text: Option<&String>) -> InteropResult<Option<chrono::NaiveDate>> {
    let Some(text) = text.filter(|text| !text.is_empty()) else {
        return Ok(None);
    };
    calendar_day(text).map(Some).ok_or_else(|| {
        InteropError::ParseError(format!(
            "the effective date '{}' is not a date of the form YYYY-MM-DD",
            crate::condition_expr::excerpt(text)
        ))
    })
}

/// The jurisdiction of the report: at least one statute names it, and all
/// that name one agree.
pub(crate) fn jurisdiction(statutes: &[Statute]) -> InteropResult<String> {
    let mut found: Option<&String> = None;
    for statute in statutes {
        let Some(value) = statute.jurisdiction.as_ref().filter(|j| !j.is_empty()) else {
            continue;
        };
        if found.is_some_and(|before| before != value) {
            return Err(invalid(
                statute,
                "its jurisdiction differs from that of another statute of the report",
            ));
        }
        found = Some(value);
    }
    found
        .cloned()
        .ok_or_else(|| InteropError::missing_field("jurisdiction of the report"))
}

/// The effect parameter `name` as a finite number.
pub(crate) fn number(statute: &Statute, name: &str) -> InteropResult<f64> {
    need(statute, name)?
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite())
        .ok_or_else(|| invalid(statute, format!("'{name}' is not a number")))
}

/// [`number`], if the parameter is there.
pub(crate) fn optional_number(statute: &Statute, name: &str) -> InteropResult<Option<f64>> {
    optional(statute, name)
        .map(|_| number(statute, name))
        .transpose()
}

/// `text`, if it is a Legal Entity Identifier.
pub(crate) fn lei<'s>(statute: &'s Statute, text: &'s str) -> InteropResult<&'s str> {
    if is_lei(text) {
        Ok(text)
    } else {
        Err(invalid(
            statute,
            format!("'{text}' is not a Legal Entity Identifier (ISO 17442)"),
        ))
    }
}

/// `statutes` with `metadata` as effect parameters, for the exporters that
/// are given the values of the document beside the statutes. A statute that
/// says something else is an error; an empty value of `metadata` is not put
/// anywhere.
pub(crate) fn with_parameters(
    statutes: &[Statute],
    metadata: &[(&str, Option<&str>)],
) -> InteropResult<Vec<Statute>> {
    let mut statutes = statutes.to_vec();
    for statute in &mut statutes {
        for (name, value) in metadata {
            let Some(value) = value.filter(|v| !v.trim().is_empty()) else {
                continue;
            };
            if optional(statute, name).is_some_and(|own| own != value) {
                return Err(invalid(
                    statute,
                    format!("'{name}' differs from the metadata of the document"),
                ));
            }
            statute
                .effect
                .parameters
                .insert((*name).to_string(), value.to_string());
        }
    }
    Ok(statutes)
}

/// Gives every statute `jurisdiction`; one that has another is an error.
pub(crate) fn set_jurisdiction(statutes: &mut [Statute], jurisdiction: &str) -> InteropResult<()> {
    if jurisdiction.is_empty() {
        return Ok(());
    }
    for statute in statutes {
        match &statute.jurisdiction {
            Some(own) if !own.is_empty() && own != jurisdiction => {
                return Err(invalid(
                    statute,
                    "its jurisdiction differs from the metadata of the document",
                ));
            }
            _ => statute.jurisdiction = Some(jurisdiction.to_string()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_digits_and_addresses_are_checked() {
        assert!(is_lei("5493001KJTIIGC8Y1R12"));
        assert!(!is_lei("5493001KJTIIGC8Y1R13"));
        assert!(!is_lei("BANK123456789012"));
        for good in [
            "US0378331005",
            "GB0002374006",
            "DE000BAY0017",
            "AU0000XVGZA3",
        ] {
            assert!(is_isin(good), "{good}");
        }
        for bad in [
            "US0378331006",
            "US037833100",
            "us0378331005",
            "US037833100A",
            "",
        ] {
            assert!(!is_isin(bad), "{bad}");
        }
        assert!(calendar_day("2024-02-29").is_some());
        for bad in [
            "soon",
            "2024-1-5",
            "2023-02-29",
            "2024-01-05 or so",
            "+2024-01-05",
        ] {
            assert!(calendar_day(bad).is_none(), "{bad}");
        }
        for good in [
            "a@b.example",
            "a.b+c@host",
            "\"a b\"@x.org",
            "a@[127.0.0.1]",
        ] {
            assert!(is_email(good), "{good}");
        }
        for bad in [
            "", "a", "@b", "a@", "a..b@c", "a b@c", "a@b..c", "a@b c", "é@b",
        ] {
            assert!(!is_email(bad), "{bad}");
        }
    }
}
