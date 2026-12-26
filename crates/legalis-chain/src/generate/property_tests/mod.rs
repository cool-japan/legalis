//! Tests for a generated contract, written from what its source says: who may
//! call which function, which rule `checkEligibility` applies, and what
//! `applyEffect` records.
//!
//! Every call of a generated test names a function that the source declares,
//! with its canonical signature. A contract without any of these properties
//! gets an error, not a test that passes for every contract.

mod chaos;
mod echidna;
mod examples;
mod formal;
mod foundry;
mod guides;
mod halmos;
pub(crate) mod hardhat;
mod parts;
mod provers;
mod subject;
mod suite;
#[cfg(test)]
pub(crate) mod tests;
mod upgrade;
mod versions;
mod wake;

use legalis_core::Statute;

use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::types_19::GeneratedContract;
use subject::Subject;
use versions::NewVersion;

/// The kind of test that [`ContractGenerator::generate_property_tests`]
/// writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PropertyTestKind {
    /// Fuzz and invariant tests for Foundry (`forge test`).
    Foundry,
    /// Symbolic tests for Halmos (`halmos --function check_`).
    Halmos,
    /// Properties for Echidna, with its configuration in a comment.
    Echidna,
    /// An upgrade behind a proxy, for Foundry. The next version is the same
    /// contract with one more variable at the end.
    Upgrade,
    /// An upgrade and the way back, for Foundry.
    Rollback,
    /// The symbolic tests of Halmos for Kontrol, the prover on KEVM
    /// (`kontrol prove`).
    Kontrol,
    /// Random sequences of calls by strangers, with jumps of the time and an
    /// account that calls back when it is paid, for Foundry.
    Chaos,
}

/// What the source of a contract does not say but its tests need.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct PropertyTestOptions<'a> {
    /// Solidity expressions for the constructor, needed when it has
    /// parameters. They may name `OWNER`.
    pub constructor_arguments: Vec<String>,
    /// Solidity expressions for the initializer of an upgradeable contract.
    /// Without them, an initializer with one address gets `OWNER`.
    pub initializer_arguments: Vec<String>,
    /// The statute that the contract implements: the tests expect its rule
    /// instead of the one that the source of the contract states.
    pub statute: Option<&'a Statute>,
}

impl<'a> PropertyTestOptions<'a> {
    /// The same with arguments for the constructor.
    #[must_use]
    pub fn with_constructor_arguments(mut self, arguments: Vec<String>) -> Self {
        self.constructor_arguments = arguments;
        self
    }

    /// The same with arguments for the initializer.
    #[must_use]
    pub fn with_initializer_arguments(mut self, arguments: Vec<String>) -> Self {
        self.initializer_arguments = arguments;
        self
    }

    /// The same with the rule of a statute.
    #[must_use]
    pub fn with_statute(mut self, statute: &'a Statute) -> Self {
        self.statute = Some(statute);
        self
    }
}

impl ContractGenerator {
    /// Tests of a Solidity contract that are derived from its source:
    ///
    /// - nobody but the owner can call the functions that check for the owner,
    /// - the owner stays the same, where no function changes it,
    /// - `checkEligibility` accepts exactly the facts that meet the rule,
    /// - `applyEffect` records the beneficiary and pays what it says,
    /// - calls of strangers leave that record alone (Foundry and Echidna, where
    ///   no function is open to them that writes to it).
    ///
    /// Without [`PropertyTestOptions::statute`] the expected rule is copied
    /// from the source. The tests then notice a later change of the contract,
    /// but not a rule that was wrong from the start. A rule that asks for a
    /// text is in the source as a hash, which random facts never meet: the
    /// tests for Foundry and Echidna then leave it out and say so. The contract
    /// is imported
    /// from `../src/<name>.sol`.
    ///
    /// # Errors
    ///
    /// An error that
    /// [`ChainError::is_not_configured`](crate::ChainError::is_not_configured)
    /// recognises when arguments of the constructor or the initializer are
    /// missing; an unsupported error for upgrade tests of a contract without
    /// an initializer; and other errors when the source has none of the
    /// properties, is not Solidity, or does not fit the statute.
    pub fn generate_property_tests(
        &self,
        contract: &GeneratedContract,
        kind: PropertyTestKind,
        options: &PropertyTestOptions<'_>,
    ) -> ChainResult<String> {
        let subject = Subject::read(contract, options)?;
        match kind {
            PropertyTestKind::Foundry => foundry::render(&subject),
            PropertyTestKind::Halmos => halmos::render(&subject, halmos::Tool::Halmos),
            PropertyTestKind::Kontrol => halmos::render(&subject, halmos::Tool::Kontrol),
            PropertyTestKind::Chaos => chaos::render(&subject),
            PropertyTestKind::Echidna => echidna::render(&subject),
            PropertyTestKind::Upgrade => upgrade::render(&subject, false),
            PropertyTestKind::Rollback => upgrade::render(&subject, true),
        }
    }

    /// Tests that upgrade the contract behind its proxy: see
    /// [`PropertyTestKind::Upgrade`].
    ///
    /// # Errors
    ///
    /// As [`Self::generate_property_tests`].
    pub fn generate_upgrade_simulation_tests(
        &self,
        contract: &GeneratedContract,
    ) -> ChainResult<String> {
        self.generate_property_tests(
            contract,
            PropertyTestKind::Upgrade,
            &PropertyTestOptions::default(),
        )
    }

    /// Tests that upgrade the contract and go back to the old version: see
    /// [`PropertyTestKind::Rollback`].
    ///
    /// # Errors
    ///
    /// As [`Self::generate_property_tests`].
    pub fn generate_rollback_safety_verification(
        &self,
        contract: &GeneratedContract,
    ) -> ChainResult<String> {
        self.generate_property_tests(
            contract,
            PropertyTestKind::Rollback,
            &PropertyTestOptions::default(),
        )
    }

    /// Symbolic tests for Halmos: see [`Self::generate_property_tests`].
    ///
    /// # Errors
    ///
    /// As [`Self::generate_property_tests`].
    pub fn generate_halmos_tests(&self, contract: &GeneratedContract) -> ChainResult<String> {
        self.generate_property_tests(
            contract,
            PropertyTestKind::Halmos,
            &PropertyTestOptions::default(),
        )
    }

    /// Symbolic tests for Kontrol: see [`Self::generate_property_tests`].
    ///
    /// # Errors
    ///
    /// As [`Self::generate_property_tests`].
    pub fn generate_kontrol_spec(&self, contract: &GeneratedContract) -> ChainResult<String> {
        self.generate_property_tests(
            contract,
            PropertyTestKind::Kontrol,
            &PropertyTestOptions::default(),
        )
    }

    /// Tests in Python for Wake (`wake test`): the owner, functions that only
    /// the owner may call, facts that meet the rule of `checkEligibility` and
    /// facts that miss a condition of it, and the record of `applyEffect`.
    ///
    /// # Errors
    ///
    /// An error for a source that cannot be read or gives nothing to test, and
    /// an unsupported error for a contract whose constructor or initializer
    /// takes arguments.
    pub fn generate_wake_tests(&self, contract: &GeneratedContract) -> ChainResult<String> {
        wake::render(&Subject::read(contract, &PropertyTestOptions::default())?)
    }

    /// Random sequences of calls for Foundry. Strangers, one of them a contract
    /// that calls back when it is paid, call every function of the contract
    /// with random values while the time jumps. After each call
    ///
    /// - no stranger was let in where only the owner may be,
    /// - the strangers have no more ether than at the start, though the
    ///   contract holds some,
    /// - the owner is the same, where no function changes it,
    /// - the record of `applyEffect` holds what the owner applied, and
    /// - `checkEligibility` still accepts exactly the facts that meet the rule.
    ///
    /// # Errors
    ///
    /// As [`Self::generate_property_tests`], and an error for a contract with
    /// neither a function to call nor a rule.
    pub fn generate_chaos_tests(&self, contract: &GeneratedContract) -> ChainResult<String> {
        self.generate_property_tests(
            contract,
            PropertyTestKind::Chaos,
            &PropertyTestOptions::default(),
        )
    }

    /// Properties for Echidna: see [`Self::generate_property_tests`].
    ///
    /// # Errors
    ///
    /// As [`Self::generate_property_tests`].
    pub fn generate_echidna_tests(&self, contract: &GeneratedContract) -> ChainResult<String> {
        self.generate_property_tests(
            contract,
            PropertyTestKind::Echidna,
            &PropertyTestOptions::default(),
        )
    }

    /// Fuzz and invariant tests for Foundry: see
    /// [`Self::generate_property_tests`].
    ///
    /// # Errors
    ///
    /// As [`Self::generate_property_tests`].
    pub fn generate_foundry_invariant_tests(
        &self,
        contract: &GeneratedContract,
    ) -> ChainResult<String> {
        self.generate_property_tests(
            contract,
            PropertyTestKind::Foundry,
            &PropertyTestOptions::default(),
        )
    }

    /// Fuzz and invariant tests for Foundry: the same as
    /// [`Self::generate_foundry_invariant_tests`].
    ///
    /// The expected rule of `checkEligibility` is copied from the contract.
    /// To test it against the statute, use [`Self::generate_property_tests`]
    /// with [`PropertyTestOptions::with_statute`].
    ///
    /// # Errors
    ///
    /// As [`Self::generate_property_tests`].
    pub fn generate_property_based_tests(
        &self,
        contract: &GeneratedContract,
    ) -> ChainResult<String> {
        self.generate_foundry_invariant_tests(contract)
    }

    /// The tests of [`Self::generate_foundry_invariant_tests`] on a fork of a
    /// live chain: the contract is deployed on the state of the block
    /// `FORK_BLOCK_NUMBER` that the node at `FORK_RPC_URL` returns. Both are
    /// variables of the environment, and the tests fail without them.
    ///
    /// # Errors
    ///
    /// As [`Self::generate_property_tests`].
    pub fn generate_fork_testing_utilities(
        &self,
        contract: &GeneratedContract,
    ) -> ChainResult<String> {
        foundry::render_on_fork(&Subject::read(contract, &PropertyTestOptions::default())?)
    }

    /// How to find out with Gambit, a tool that plants defects, whether the
    /// tests of the contract notice them.
    ///
    /// # Errors
    ///
    /// An error for a source that is not Solidity, cannot be read or has no
    /// function to change.
    pub fn generate_mutation_tests(&self, contract: &GeneratedContract) -> ChainResult<String> {
        guides::mutation(&Subject::read(contract, &PropertyTestOptions::default())?)
    }

    /// The tests of [`Self::generate_echidna_tests`] with configurations for
    /// Echidna and Medusa that are guided by coverage.
    ///
    /// # Errors
    ///
    /// As [`Self::generate_property_tests`].
    pub fn generate_coverage_guided_fuzzing(
        &self,
        contract: &GeneratedContract,
    ) -> ChainResult<String> {
        guides::coverage(&Subject::read(contract, &PropertyTestOptions::default())?)
    }

    /// Tests that give the same calls to the contract and to its next
    /// version, which they expect as `<name>V2` in `../src/<name>V2.sol`: see
    /// [`Self::generate_version_comparison_tests`], which takes the source of
    /// both.
    ///
    /// # Errors
    ///
    /// As [`Self::generate_version_comparison_tests`].
    pub fn generate_comparative_tests(&self, contract: &GeneratedContract) -> ChainResult<String> {
        let subject = Subject::read(contract, &PropertyTestOptions::default())?;
        let new = NewVersion {
            name: format!("{}V2", subject.name),
            file: format!("{}V2", subject.file),
            subject: None,
        };
        versions::render(&subject, &new)
    }

    /// Tests for Foundry that make the same calls to two versions of a
    /// contract, one by one and in random sequences. They fail when the new
    /// version
    ///
    /// - accepts a call that the old one refuses, or the other way round,
    /// - gives another answer or another reason for a refusal,
    /// - writes other events,
    /// - pays another sum to the account that a call names, or
    /// - reads differently afterwards.
    ///
    /// Every function of the old version is called; one that the new version
    /// lacks makes the tests fail. A comment names what only one version has,
    /// and what is not called because it takes a struct.
    ///
    /// The old version is imported from `../src/<name>.sol`. The new one is
    /// too, or from `../src/v2/<name>.sol` when both have the same name. Each
    /// has its own arguments for the constructor. With a statute in
    /// `old_options`, the facts for `checkEligibility` include the texts that
    /// it names; without one, a rule that asks for a text is compared only by
    /// the reasons of its refusals.
    ///
    /// # Errors
    ///
    /// An error that
    /// [`ChainError::is_not_configured`](crate::ChainError::is_not_configured)
    /// recognises when arguments are missing, and other errors when a source
    /// cannot be read or has no function to call.
    pub fn generate_version_comparison_tests(
        &self,
        old: &GeneratedContract,
        old_options: &PropertyTestOptions<'_>,
        new: &GeneratedContract,
        new_options: &PropertyTestOptions<'_>,
    ) -> ChainResult<String> {
        let subject = Subject::read(old, old_options)?;
        let next = Subject::read(new, new_options)?;
        let new = NewVersion {
            name: next.name.clone(),
            file: if next.file == subject.file {
                format!("v2/{}", next.file)
            } else {
                next.file.clone()
            },
            subject: Some(&next),
        };
        versions::render(&subject, &new)
    }

    /// How to run the SMTChecker of solc on the contract, with a contract
    /// that asserts its rule where it has one.
    ///
    /// # Errors
    ///
    /// An error for a source that is not Solidity or cannot be read.
    pub fn generate_smt_checker_integration(
        &self,
        contract: &GeneratedContract,
    ) -> ChainResult<String> {
        provers::smt_checker(contract)
    }

    /// A specification for the Certora Prover with the functions of the
    /// contract, the rules on its owner, and the rule of `checkEligibility`
    /// where the specification language can say it.
    ///
    /// # Errors
    ///
    /// As [`Self::generate_property_tests`].
    pub fn generate_certora_spec_template(
        &self,
        contract: &GeneratedContract,
    ) -> ChainResult<String> {
        provers::certora(&Subject::read(contract, &PropertyTestOptions::default())?)
    }
}
