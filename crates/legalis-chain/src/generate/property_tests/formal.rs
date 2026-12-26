//! Specifications for verification tools: a file for the Certora Prover,
//! annotations for Scribble, settings for Slither, and a list of the
//! properties. All of them are derived from the source of the contract.

use super::PropertyTestOptions;
use super::provers;
use super::subject::{Call, Record, Subject};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::solidity::ast::Function;
use crate::solidity::check_language;
use crate::solidity::scope::Sources;
use crate::types::FormalVerificationConfig;
use crate::types_19::{ChainError, GeneratedContract};

/// The settings of Slither, which reads them from `slither.config.json`.
const SLITHER: &str = r#"{
  "detectors_to_run": "all",
  "exclude_dependencies": true,
  "exclude_informational": false,
  "exclude_optimization": false,
  "exclude_low": false,
  "exclude_medium": false,
  "exclude_high": false,
  "filter_paths": "(lib|node_modules|test)/"
}
"#;

/// Something that holds before and after every call, or for one call.
struct Property {
    title: String,
    /// In Solidity, for the reader.
    text: String,
    certora: bool,
    scribble: bool,
}

/// An annotation, and the offset of the declaration that it stands before.
struct Annotation {
    at: usize,
    text: String,
}

fn annotated(source: &str, mut all: Vec<Annotation>) -> String {
    all.sort_by_key(|a| a.at);
    let mut out = String::with_capacity(source.len());
    let mut done = 0;
    for Annotation { at, text } in all {
        out.push_str(&source[done..at]);
        let line = source[..at].rfind('\n').map_or(0, |end| end + 1);
        let before = &source[line..at];
        // The annotation takes the place of the declaration in its line.
        let indent = if before.trim().is_empty() {
            before
        } else {
            out.push('\n');
            ""
        };
        out.push_str(&format!("/// {text}\n{indent}"));
        done = at;
    }
    out.push_str(&source[done..]);
    out
}

/// The owner in the words of the contract itself. OpenZeppelin's `owner()` is
/// public; one that is written out here and external has no such words.
fn owner_inside(subject: &Subject) -> Option<&'static str> {
    if !subject.has_owner {
        return None;
    }
    let declared = subject.entries.iter().any(|e| e.signature == "owner()");
    subject
        .owner_from_inside
        .or((!declared).then_some("owner()"))
}

struct Writer<'a, 's> {
    subject: &'a Subject,
    sources: &'a Sources<'s>,
}

impl Writer<'_, '_> {
    fn function(&self, call: &Call) -> Option<&Function> {
        let entry = self
            .subject
            .entries
            .iter()
            .find(|e| e.signature == call.signature)?;
        entry
            .function
            .map(|at| &self.sources.contract(entry.owner).members.functions[at])
    }

    /// `eligible[who]` for a variable, `eligible(who)` for a function that the
    /// contract can call itself.
    fn record(&self, name: &str, who: &str) -> Option<String> {
        let signature = format!("{name}(address)");
        let entry = self
            .subject
            .entries
            .iter()
            .find(|e| e.signature == signature)?;
        match entry.function {
            None => Some(format!("{name}[{who}]")),
            Some(at) => {
                let function = &self.sources.contract(entry.owner).members.functions[at];
                (function.visibility == crate::solidity::ast::Visibility::Public)
                    .then(|| format!("{name}({who})"))
            }
        }
    }

    fn annotations(&self) -> Vec<Annotation> {
        let subject = self.subject;
        let mut out = Vec::new();
        let mut before = |function: &Function, text: String| {
            out.push(Annotation {
                at: function.span.start,
                text,
            });
        };
        if let Some(rule) = &subject.rule
            && let Some(function) = self.function(&rule.call)
        {
            for condition in rule.conditions(str::to_string) {
                // Every fact meets the rule of a statute without conditions.
                if condition == "true" {
                    continue;
                }
                before(
                    function,
                    format!(
                        "#if_succeeds {{:msg \"accepts only facts that meet the rule\"}} \
                         $result ==> ({condition});"
                    ),
                );
            }
        }
        if let Some(owner) = owner_inside(subject) {
            for call in subject.guarded() {
                if let Some(function) = self.function(call) {
                    before(
                        function,
                        format!(
                            "#if_succeeds {{:msg \"only the owner can call it\"}} \
                             old({owner}) == msg.sender;"
                        ),
                    );
                }
            }
        }
        let applies = subject
            .guarded()
            .find(|c| c.signature == "applyEffect(address)")
            .and_then(|call| self.function(call));
        if let (Some(effect), Some(function)) = (&subject.effect, applies)
            && let Some(who) = function.parameters.first().and_then(|p| p.name.as_deref())
        {
            let claim = match effect.record {
                Record::Flag(name) => self.record(name, who),
                Record::PaidCoin => self
                    .record("paid", who)
                    .map(|paid| format!("{paid} == old({paid}) + PAYMENT")),
                Record::PaidToken => self
                    .record("paid", who)
                    .map(|paid| format!("{paid} == old({paid}) + old(paymentAmount())")),
            };
            if let Some(claim) = claim {
                before(
                    function,
                    format!("#if_succeeds {{:msg \"records the effect\"}} {claim};"),
                );
            }
        }
        out
    }
}

/// The source with the properties as annotations of Scribble.
fn scribble(subject: &Subject, contract: &GeneratedContract) -> ChainResult<String> {
    let sources = Sources::read([contract], "annotations for Scribble")?;
    let annotations = Writer {
        subject,
        sources: &sources,
    }
    .annotations();
    if annotations.is_empty() {
        return Err(ChainError::GenerationError(format!(
            "{} has no property that Scribble can state",
            subject.name
        )));
    }
    Ok(annotated(&contract.source, annotations))
}

fn properties(subject: &Subject) -> Vec<Property> {
    let mut out = Vec::new();
    let mut add = |title: String, text: String, certora: bool, scribble: bool| {
        out.push(Property {
            title,
            text,
            certora,
            scribble,
        });
    };
    let inside = owner_inside(subject).is_some();
    for call in subject.guarded() {
        add(
            format!("Only the owner can call `{}`", call.signature),
            "msg.sender == owner".to_string(),
            true,
            inside,
        );
    }
    if subject.owner_is_fixed {
        add(
            "No call changes the owner".to_string(),
            "owner() == old(owner())".to_string(),
            true,
            false,
        );
    }
    if let Some(rule) = &subject.rule {
        for (condition, certora) in rule
            .conditions(str::to_string)
            .into_iter()
            .zip(provers::stated(rule))
            .filter(|(condition, _)| condition != "true")
        {
            add(
                "`checkEligibility` accepts only facts with".to_string(),
                condition,
                certora,
                true,
            );
        }
    }
    if let Some(effect) = &subject.effect {
        let (record, text) = match effect.record {
            Record::Flag(name) => (name, format!("{name}(beneficiary)")),
            Record::PaidCoin => (
                "paid",
                "paid(beneficiary) == old(paid(beneficiary)) + PAYMENT()".to_string(),
            ),
            Record::PaidToken => (
                "paid",
                "paid(beneficiary) == old(paid(beneficiary)) + paymentAmount()".to_string(),
            ),
        };
        add(
            "`applyEffect` records the effect".to_string(),
            text,
            true,
            true,
        );
        if effect.other_writers.is_empty() {
            add(
                format!("Nobody but the owner changes `{record}`"),
                format!("{record}(who) == old({record}(who)) || msg.sender == owner"),
                true,
                false,
            );
        }
    }
    out
}

/// The list of the properties. `files` are the names of the specifications
/// for Certora and Scribble, where they are written.
fn invariants(subject: &Subject, files: [Option<&str>; 2]) -> String {
    let name = &subject.name;
    let mut out = format!(
        "# Invariants of {name}\n\n\
         Derived from the source of the contract{}. This list proves nothing: the tools that check\n\
         the properties do.\n\n",
        match &subject.rule {
            Some(rule) if rule.origin == "the statute" => ", and its rule from the statute",
            _ => "",
        }
    );
    let tests = "the tests of `generate_property_tests`";
    let [certora, scribble] = files;
    for (index, property) in properties(subject).iter().enumerate() {
        let mut by = Vec::new();
        for (stated, file) in [(property.certora, certora), (property.scribble, scribble)] {
            if let Some(file) = file.filter(|_| stated) {
                by.push(format!("`{file}`"));
            }
        }
        by.push(tests.to_string());
        out.push_str(&format!(
            "## INV{}\n\n{}\n\n```solidity\n{}\n```\n\nChecked by {}.\n\n",
            index + 1,
            property.title,
            property.text,
            by.join(", ")
        ));
    }
    if let Some(effect) = &subject.effect
        && subject.rule.is_some()
        && !effect.asks_for_eligibility
    {
        out.push_str(
            "## Not an Invariant\n\n\
             `applyEffect` does not ask `checkEligibility`. The owner answers for whom the effect is\n\
             applied to; nothing in the contract makes sure that this account was eligible.\n\n",
        );
    }
    let left = format!("{}{}", subject.left_out(), subject.left_to_chance());
    if !left.is_empty() {
        out.push_str("## Left Out\n\n");
        for line in left.lines() {
            out.push_str(&format!("{}\n", line.trim_start_matches("// ")));
        }
    }
    out.trim_end().to_string() + "\n"
}

impl ContractGenerator {
    /// Specifications of a Solidity contract for the tools that `config`
    /// names, as `(file, content)`: see
    /// [`Self::generate_formal_verification_with`], which can take the rule
    /// from the statute.
    ///
    /// # Errors
    ///
    /// As [`Self::generate_formal_verification_with`].
    pub fn generate_formal_verification(
        &self,
        contract: &GeneratedContract,
        config: &FormalVerificationConfig,
    ) -> ChainResult<Vec<(String, String)>> {
        self.generate_formal_verification_with(contract, config, &PropertyTestOptions::default())
    }

    /// Specifications of a Solidity contract for the tools that `config`
    /// names, as `(file, content)`:
    ///
    /// - `slither.config.json`: settings for Slither, which looks for known
    ///   patterns and needs no specification,
    /// - `<name>.spec`: rules for the Certora Prover,
    /// - `<name>_scribble.sol`: the source with annotations that Scribble turns
    ///   into assertions, for a fuzzer or a symbolic executor,
    /// - `invariants.md`: a list of the properties, and of what checks them.
    ///
    /// The properties are those of [`Self::generate_property_tests`]: who may
    /// call what, the rule of `checkEligibility`, and what `applyEffect`
    /// records. Without [`PropertyTestOptions::statute`] the rule is copied
    /// from the source, so that the specification notices a later change but
    /// not a rule that was wrong from the start. Certora's language has no
    /// counterpart of a comparison of texts; its file names the conditions
    /// that it leaves out.
    ///
    /// Nothing is proved here: the files are the input of tools that this
    /// crate does not run.
    ///
    /// # Errors
    ///
    /// An error for a source that is not Solidity; and, unless only Slither is
    /// asked for, for one that cannot be read, has none of the properties or
    /// does not fit the statute.
    pub fn generate_formal_verification_with(
        &self,
        contract: &GeneratedContract,
        config: &FormalVerificationConfig,
        options: &PropertyTestOptions<'_>,
    ) -> ChainResult<Vec<(String, String)>> {
        check_language(contract, "formal verification")?;
        let mut files = Vec::new();
        if config.slither {
            files.push(("slither.config.json".to_string(), SLITHER.to_string()));
        }
        if !(config.certora || config.scribble || config.invariants) {
            return Ok(files);
        }
        let subject = Subject::read(contract, options)?;
        subject.require_property(subject.rule.as_ref())?;
        let spec = format!("{}.spec", subject.file);
        let annotated = format!("{}_scribble.sol", subject.file);
        if config.certora {
            files.push((spec.clone(), provers::certora(&subject)?));
        }
        if config.scribble {
            files.push((annotated.clone(), scribble(&subject, contract)?));
        }
        if config.invariants {
            let list = invariants(
                &subject,
                [
                    config.certora.then_some(spec.as_str()),
                    config.scribble.then_some(annotated.as_str()),
                ],
            );
            files.push(("invariants.md".to_string(), list));
        }
        Ok(files)
    }

    /// The same as [`Self::generate_formal_verification`].
    ///
    /// # Errors
    ///
    /// As [`Self::generate_formal_verification_with`].
    pub fn generate_solidity_formal_verification(
        &self,
        contract: &GeneratedContract,
        config: &FormalVerificationConfig,
    ) -> ChainResult<Vec<(String, String)>> {
        self.generate_formal_verification(contract, config)
    }
}
