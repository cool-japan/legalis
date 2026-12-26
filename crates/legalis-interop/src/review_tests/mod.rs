//! What the two reviews of this crate found, as tests: each one failed on the
//! code that was reviewed.

mod extra;
#[cfg(feature = "batch")]
mod files;
mod injection;
mod robust;
mod semantics;
mod values;

use crate::{ConversionReport, InteropResult, LegalConverter, LegalFormat};
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};

pub(super) type TestResult = Result<(), Box<dyn std::error::Error>>;

pub(super) fn import(
    source: &str,
    format: LegalFormat,
) -> InteropResult<(Vec<Statute>, ConversionReport)> {
    LegalConverter::new().import(source, format)
}

pub(super) fn export(
    statutes: &[Statute],
    format: LegalFormat,
) -> InteropResult<(String, ConversionReport)> {
    LegalConverter::new().export(statutes, format)
}

pub(super) fn statute(id: &str, kind: EffectType, text: &str) -> Statute {
    Statute::new(id, id, Effect::new(kind, text))
}

pub(super) fn adult() -> Condition {
    Condition::age(ComparisonOp::GreaterOrEqual, 18)
}

/// All notes of a report as one text.
pub(super) fn notes(report: &ConversionReport) -> String {
    let all = report.unsupported_features.iter().chain(&report.warnings);
    all.cloned().collect::<Vec<_>>().join(" | ")
}

pub(super) const XBRL: &str = r#"<xbrli:xbrl xmlns:xbrli="http://www.xbrl.org/2003/instance"
  xmlns:iso4217="http://www.xbrl.org/2003/iso4217" xmlns:ex="urn:ex" xmlns:xbrldi="http://xbrl.org/2006/xbrldi">
  <link:schemaRef xmlns:link="http://www.xbrl.org/2003/linkbase" xmlns:xlink="http://www.w3.org/1999/xlink" xlink:type="simple" xlink:href="ex.xsd"/>
  <xbrli:context id="c"><xbrli:entity>
    <xbrli:identifier scheme="urn:cik">0001</xbrli:identifier></xbrli:entity>
    <xbrli:period><xbrli:instant>2019-03-31</xbrli:instant></xbrli:period></xbrli:context>
  <xbrli:unit id="u"><xbrli:measure>iso4217:JPY</xbrli:measure></xbrli:unit>
  <ex:Cash contextRef="c" unitRef="u" decimals="0">5</ex:Cash>
</xbrli:xbrl>"#;

use std::time::{Duration, Instant};

pub(super) fn st(id: &str, e: EffectType, d: &str) -> Statute {
    Statute::new(id, "A Title", Effect::new(e, d))
}
pub(super) fn age(v: u32) -> Condition {
    Condition::Age {
        operator: ComparisonOp::GreaterOrEqual,
        value: v,
    }
}
/// Runs `work` on its own thread; Err when it panics or takes longer than `limit`.
pub(super) fn within<T: Send + 'static>(
    limit: Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<(T, Duration), String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let start = Instant::now();
    std::thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(move || drop(tx.send(work())))
        .expect("thread");
    match rx.recv_timeout(limit) {
        Ok(v) => Ok((v, start.elapsed())),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(format!("more than {limit:?}")),
        Err(_) => Err("panicked".into()),
    }
}

pub(super) fn formats() -> Vec<LegalFormat> {
    LegalConverter::new().supported_imports()
}
