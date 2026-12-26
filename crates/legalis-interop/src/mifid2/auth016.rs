//! The ISO 20022 transaction report `auth.016.001.01` in the form of the
//! ESMA usage guideline, schema `DRAFT15auth.016.001.01_ESMAUG_Reporting`
//! (version 1.0.3, annex 2 of ESMA/2016/1521).

use super::{is_lei, need};
use crate::{InteropError, InteropResult, xml_write::escape};
use legalis_core::Statute;

const NAMESPACE: &str = "urn:iso:std:iso:20022:tech:xsd:DRAFT15auth.016.001.01";

fn invalid(statute: &Statute, name: &str, rule: &str) -> InteropError {
    InteropError::ValidationError(format!(
        "statute '{}': the effect parameter '{name}' has to be {rule}",
        statute.id
    ))
}

/// A parameter that `accepts` holds for.
fn value<'s>(
    statute: &'s Statute,
    name: &str,
    rule: &str,
    accepts: impl Fn(&str) -> bool,
) -> InteropResult<&'s str> {
    let text = need(statute, name)?;
    if accepts(text) {
        Ok(text)
    } else {
        Err(invalid(statute, name, rule))
    }
}

fn code(text: &str, longest: usize) -> bool {
    (1..=longest).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

fn mic(text: &str) -> bool {
    text.len() == 4 && code(text, 4)
}

/// An unsigned decimal of at most 18 digits, `places` of them after the point.
fn decimal(text: &str, places: usize) -> bool {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    !whole.is_empty()
        && !text.ends_with('.')
        && whole.len() + fraction.len() <= 18
        && fraction.len() <= places
        && whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
}

fn flag<'s>(statute: &'s Statute, name: &str) -> InteropResult<&'s str> {
    value(statute, name, "'true' or 'false'", |v| {
        v == "true" || v == "false"
    })
}

fn lei<'s>(statute: &'s Statute, name: &str) -> InteropResult<&'s str> {
    value(statute, name, "a Legal Entity Identifier", is_lei)
}

/// The buyer or seller: a legal entity, a market, or `INTC`.
fn party(statute: &Statute, name: &str) -> InteropResult<String> {
    let id = value(statute, name, "an LEI, a MIC or INTC", |v| {
        is_lei(v) || mic(v) || v == "INTC"
    })?;
    let element = match id {
        "INTC" => "Intl",
        _ if is_lei(id) => "LEI",
        _ => "MIC",
    };
    Ok(format!(
        "<AcctOwnr><Id><{element}>{id}</{element}></Id></AcctOwnr>"
    ))
}

/// The `Tx` element of one statute.
fn transaction(statute: &Statute) -> InteropResult<String> {
    let id = value(statute, "transaction_id", "up to 52 of A-Z and 0-9", |v| {
        code(v, 52)
    })?;
    let executing = lei(statute, "entity_lei")?;
    let submitting = lei(statute, "submitting_lei")?;
    let parameters = &statute.effect.parameters;
    match parameters.get("report_status").map(String::as_str) {
        Some("cancel") => {
            return Ok(format!(
                "<Tx><Cxl><TxId>{id}</TxId><ExctgPty>{executing}</ExctgPty>\
                 <SubmitgPty>{submitting}</SubmitgPty></Cxl></Tx>"
            ));
        }
        None | Some("new") => {}
        Some(_) => return Err(invalid(statute, "report_status", "'new' or 'cancel'")),
    }
    let investment_firm = flag(statute, "investment_firm")?;
    let buyer = party(statute, "buyer_id")?;
    let seller = party(statute, "seller_id")?;
    let transmission = flag(statute, "transmission")?;
    let time = need(statute, "trading_datetime")?;
    let time = chrono::DateTime::parse_from_rfc3339(time)
        .map_err(|_| invalid(statute, "trading_datetime", "an RFC 3339 date and time"))?
        .with_timezone(&chrono::Utc)
        .to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true);
    let capacity = value(statute, "trading_capacity", "DEAL, MTCH or AOTC", |v| {
        ["DEAL", "MTCH", "AOTC"].contains(&v)
    })?;
    let quantity = value(statute, "quantity", "a positive number of units", |v| {
        decimal(v, 17) && v.bytes().any(|b| (b'1'..=b'9').contains(&b))
    })?;
    let price = value(statute, "price", "a decimal amount", |v| {
        decimal(v.strip_prefix('-').unwrap_or(v), 13)
    })?;
    let currency = value(statute, "price_currency", "an ISO 4217 code", |v| {
        v.len() == 3 && v.bytes().all(|b| b.is_ascii_uppercase())
    })?;
    let amount = match price.strip_prefix('-') {
        Some(amount) => format!("<Amt Ccy=\"{currency}\">{amount}</Amt><Sgn>false</Sgn>"),
        None => format!("<Amt Ccy=\"{currency}\">{price}</Amt>"),
    };
    let venue = value(statute, "venue", "a Market Identifier Code", mic)?;
    let isin = value(
        statute,
        "instrument_id",
        "an ISIN with its check digit",
        crate::report_fields::is_isin,
    )?;
    let person = need(statute, "executing_person")?;
    let person = match person.strip_prefix("algorithm:") {
        Some(algorithm) if code(algorithm, 50) => format!("<Algo>{algorithm}</Algo>"),
        None if person == "client" => "<Clnt>NORE</Clnt>".to_string(),
        None if person.starts_with("person") => {
            return Err(InteropError::UnsupportedFeature(
                "auth.016 natural persons as executing person are not written".to_string(),
            ));
        }
        _ => {
            return Err(invalid(
                statute,
                "executing_person",
                "'client' or 'algorithm:' and up to 50 of A-Z and 0-9",
            ));
        }
    };
    let financing = flag(statute, "securities_financing")?;
    Ok(format!(
        "<Tx><New><TxId>{id}</TxId><ExctgPty>{executing}</ExctgPty>\
         <InvstmtPtyInd>{investment_firm}</InvstmtPtyInd><SubmitgPty>{submitting}</SubmitgPty>\
         <Buyr>{buyer}</Buyr><Sellr>{seller}</Sellr>\
         <OrdrTrnsmssn><TrnsmssnInd>{transmission}</TrnsmssnInd></OrdrTrnsmssn>\
         <Tx><TradDt>{}</TradDt><TradgCpcty>{capacity}</TradgCpcty>\
         <Qty><Unit>{quantity}</Unit></Qty><Pric><Pric><MntryVal>{amount}</MntryVal></Pric></Pric>\
         <TradVn>{venue}</TradVn></Tx><FinInstrm><Id>{isin}</Id></FinInstrm>\
         <ExctgPrsn>{person}</ExctgPrsn>\
         <AddtlAttrbts><SctiesFincgTxInd>{financing}</SctiesFincgTxInd></AddtlAttrbts></New></Tx>",
        escape(&time)?
    ))
}

pub(super) fn document(statutes: &[Statute]) -> InteropResult<String> {
    if statutes.is_empty() {
        return Err(InteropError::missing_field("transactions to report"));
    }
    let mut output = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Document xmlns=\"{NAMESPACE}\">\n\
         <FinInstrmRptgTxRpt>\n"
    );
    for statute in statutes {
        output.push_str(&transaction(statute)?);
        output.push('\n');
    }
    output.push_str("</FinInstrmRptgTxRpt>\n</Document>\n");
    Ok(output)
}
