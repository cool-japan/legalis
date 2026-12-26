//! Registers that people and institutions rely on: health and genetic
//! records, life events, carbon credits, sensors and environmental figures,
//! materials, virtual property and avatars.
//!
//! Each is one template with optional parts, see [`keep`]. What a contract
//! cannot check itself enters it by an EIP-712 statement of a registered
//! signer, or by an account that its admin has named.

use super::control::keep;
use super::{SOLIDITY_HEAD, compose, contract, insert, only_solidity, refuse};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::ident::checked_name;
use crate::types::{
    AvatarRightType, AvatarRightsConfig, EnvironmentalMetric, HealthDataConfig, IoTSensorConfig,
    MetaversePlatform, MetaversePortabilityConfig, VirtualPropertyConfig, VirtualPropertyType,
};
use crate::types_19::{
    BiodiversityOffsetConfig, CarbonCreditConfig, CarbonCreditType, CircularEconomyConfig,
    EnvironmentalMonitoringConfig, GeneratedContract, GeneticPrivacyConfig, GeneticPrivacyLevel,
    HealthDataType, IoTSensorType, LifeEventTriggerConfig, LifeEventType, TargetPlatform,
    ZkProofSystem,
};
use crate::verifiers::solidity::{Attested, ProofCheck, Statement, halves, public_inputs};

/// What `MAX_ATTESTORS` is in the contract for life events.
const MAX_ATTESTORS: u32 = 64;

/// A template with the parts that are wanted, its own parts of code put in.
fn register(
    name: &str,
    template: &str,
    parts: &[(&str, bool)],
    texts: &[(&str, &str)],
) -> GeneratedContract {
    let body = compose(&keep(template, parts), texts);
    let source = format!("{SOLIDITY_HEAD}{}", insert(&body, &[("__NAME__", name)]));
    contract(name.to_string(), source, TargetPlatform::Solidity, None)
}

fn checked(generator: &ContractGenerator, what: &str, name: &str) -> ChainResult<()> {
    only_solidity(generator.platform, what)?;
    checked_name("contract name", name)?;
    Ok(())
}

impl ContractGenerator {
    /// Generates a register of health records, by the hash of each document.
    ///
    /// Patients enter records and let providers see them until a point in
    /// time; the documents stay off the chain with whoever holds them. A
    /// registered signer (`oracle_address`, or the constructor's argument) can
    /// confirm a record with an EIP-712 statement.
    ///
    /// - `encrypted`: a grant carries the key of the documents, which the
    ///   patient has encrypted for the provider.
    /// - `hipaa_compliant`: a provider states for each record why it gets it,
    ///   and the patient can read that (an accounting of disclosures, as 45
    ///   CFR 164.528 asks for). This one function is all that the flag adds;
    ///   it makes nobody compliant.
    ///
    /// # Errors
    ///
    /// An error for other platforms than Solidity, a name that is no
    /// identifier and an invalid oracle address.
    pub fn generate_health_data_contract(
        &self,
        contract_name: &str,
        config: &HealthDataConfig,
    ) -> ChainResult<GeneratedContract> {
        checked(self, "health data contracts", contract_name)?;
        let attested = Attested::new(contract_name, config.oracle_address.as_deref())?;
        let statement = Statement::new(
            "HealthRecordCheck",
            2,
            &[
                ("address", "patient", "patient"),
                ("uint256", "recordId", "recordId"),
                ("bytes32", "dataHash", "record.dataHash"),
            ],
        );
        let kind = match config.data_type {
            HealthDataType::VitalSigns => "vital signs",
            HealthDataType::MedicalRecords => "medical records",
            HealthDataType::VaccinationStatus => "vaccinations",
            HealthDataType::GeneticMarkers => "genetic health markers",
            HealthDataType::FitnessData => "fitness data",
        };
        Ok(register(
            contract_name,
            include_str!("health.sol"),
            &[
                ("encrypted", config.encrypted),
                ("accounting", config.hipaa_compliant),
            ],
            &[
                ("__ATTESTED__\n", attested.base),
                ("__KIND__", kind),
                ("__DECLARATION__\n", &statement.declaration()),
                ("__REQUIRE__\n", &statement.require()),
                ("__PARAMETER__", attested.parameter),
                ("__INITIALIZER__", &attested.initializer),
            ],
        ))
    }

    /// Generates a register of genetic records, by the hash of each file,
    /// which are deleted after `retention_period` days.
    ///
    /// - `ControlledAccess`: each person enters the own records and says who
    ///   may get the files.
    /// - `Pseudonymization`: a custodian enters them under pseudonyms.
    /// - `ZeroKnowledge`: as `ControlledAccess`, and a person can prove
    ///   statements about a record with a Groth16 proof. The constructor takes
    ///   the verifier of the circuit, which this function does not write: its
    ///   public inputs are the two halves of the hash, the account and the
    ///   number of the statement.
    /// - `FullAnonymization`: a custodian enters whole data sets of at least
    ///   10 persons, and nothing about a single one.
    ///
    /// With `consent_management` nothing is stored and nobody gets access
    /// without a consent; with `audit_logging` each access is noted with its
    /// purpose. A chain keeps the history of what was deleted.
    ///
    /// # Errors
    ///
    /// An error for other platforms than Solidity, a name that is no
    /// identifier, a retention period of 0 or more than 36500 days, and for
    /// `FullAnonymization` with `consent_management`: a consent belongs to a
    /// person, whom the contract must not know then.
    pub fn generate_genetic_privacy_contract(
        &self,
        contract_name: &str,
        config: &GeneticPrivacyConfig,
    ) -> ChainResult<GeneratedContract> {
        checked(self, "genetic privacy contracts", contract_name)?;
        if !(1..=36_500).contains(&config.retention_period) {
            return refuse(format!(
                "a retention period of {} days (1 to 36500 are possible)",
                config.retention_period
            ));
        }
        let retention = config.retention_period.to_string();
        if config.privacy_level == GeneticPrivacyLevel::FullAnonymization {
            if config.consent_management {
                return refuse(
                    "a register of consents says who took part, so the data would not be anonymous",
                );
            }
            return Ok(register(
                contract_name,
                include_str!("genetic_batches.sol"),
                &[("audit", config.audit_logging)],
                &[("__RETENTION__", &retention)],
            ));
        }
        let custodian = config.privacy_level == GeneticPrivacyLevel::Pseudonymization;
        let zk = config.privacy_level == GeneticPrivacyLevel::ZeroKnowledge;
        let [high, low] = halves("dataHash");
        let inputs = [
            high,
            low,
            "uint256(uint160(msg.sender))".to_string(),
            "statement".to_string(),
        ];
        let check = ProofCheck::new(
            ZkProofSystem::Groth16,
            inputs.len(),
            "genetic privacy contracts",
        )?;
        let pick =
            |with: &'static str, without: &'static str| if custodian { with } else { without };
        Ok(register(
            contract_name,
            include_str!("genetic.sol"),
            &[
                ("custodian", custodian),
                ("zk", zk),
                ("consent", config.consent_management),
                ("audit", config.audit_logging),
            ],
            &[
                ("__PROOF__\n", &check.declaration),
                (
                    "__LEVEL__",
                    if custodian {
                        "pseudonymous"
                    } else if zk {
                        "controlled access, and zero-knowledge proofs about them"
                    } else {
                        "controlled access"
                    },
                ),
                ("__RETENTION__", &retention),
                ("__INTERFACE__", &check.interface),
                ("__INPUTS__\n", &public_inputs(&inputs)),
                ("__VERIFY__\n", &check.function),
                ("__KEY__", pick("bytes32", "address")),
                ("__WHO__", pick("Enter a person's", "Give the caller's")),
                ("__FIRST__", pick("bytes32 subject", "")),
                ("__MORE__", pick("bytes32 subject, ", "")),
                ("__SUBJECT__", pick("subject", "msg.sender")),
                ("__GATE__", pick("onlyCustodian ", "")),
            ],
        ))
    }

    /// Generates a contract that carries out what a person has planned for a
    /// life event: transfers of ether and tokens, which the person puts into
    /// the contract with the plan, and rights to give or take.
    ///
    /// - `require_attestations`: as many attestors as `min_attestations`, whom
    ///   the admin names, confirm the event, each once. Otherwise the admin
    ///   confirms it alone.
    /// - `auto_execute`: the plan is carried out with the confirmation.
    ///   Otherwise anybody can have it carried out from then on.
    ///
    /// The contract imports version 5 of the OpenZeppelin contracts.
    ///
    /// # Errors
    ///
    /// An error for other platforms than Solidity, a name that is no
    /// identifier, and for a number of attestations that is 0 or more than 64.
    pub fn generate_life_event_trigger_contract(
        &self,
        contract_name: &str,
        config: &LifeEventTriggerConfig,
    ) -> ChainResult<GeneratedContract> {
        checked(self, "life event contracts", contract_name)?;
        if config.require_attestations && !(1..=MAX_ATTESTORS).contains(&config.min_attestations) {
            return refuse(format!(
                "{} attestations (1 to {MAX_ATTESTORS} are possible)",
                config.min_attestations
            ));
        }
        let kind = match config.event_type {
            LifeEventType::Birth => "birth",
            LifeEventType::Marriage => "marriage",
            LifeEventType::Divorce => "divorce",
            LifeEventType::Death => "death",
            LifeEventType::MedicalDiagnosis => "medical diagnosis",
            LifeEventType::Recovery => "recovery",
        };
        Ok(register(
            contract_name,
            include_str!("life_event.sol"),
            &[
                ("attested", config.require_attestations),
                ("auto", config.auto_execute),
            ],
            &[
                ("__KIND__", kind),
                ("__MINIMUM__", &config.min_attestations.to_string()),
            ],
        ))
    }

    /// Generates a register of carbon credits.
    ///
    /// Whoever has a credit in a registry enters it with a hash of the
    /// registry and its serial there. Its issuer gets the tokens, each worth
    /// `co2_per_token` kilograms, when it is verified, and can give them to
    /// others. An entry of a registry can be verified once.
    ///
    /// - `verification_oracle`: a registered signer (`oracle_address`, or the
    ///   constructor's argument) verifies with an EIP-712 statement. Otherwise
    ///   the admin does, and `oracle_address` is not used.
    /// - `retirement_tracking`: holders can use up tokens for good.
    ///
    /// The contract trusts the verifier that the credit exists and is blocked
    /// in its registry.
    ///
    /// # Errors
    ///
    /// An error for other platforms than Solidity, a name that is no
    /// identifier, an invalid oracle address and for tokens worth nothing.
    pub fn generate_carbon_credit_contract(
        &self,
        contract_name: &str,
        config: &CarbonCreditConfig,
    ) -> ChainResult<GeneratedContract> {
        checked(self, "carbon credit contracts", contract_name)?;
        if config.co2_per_token == 0 {
            return refuse("a token of a carbon credit has to stand for some CO2");
        }
        let attested = Attested::new(contract_name, config.oracle_address.as_deref())?;
        let statement = Statement::new(
            "CarbonCreditCheck",
            1,
            &[
                ("uint256", "creditId", "creditId"),
                ("address", "issuer", "credit.issuer"),
                ("uint256", "tokens", "credit.tokens"),
                ("uint256", "co2PerToken", "CO2_PER_TOKEN"),
                ("bytes32", "registryEntry", "credit.registryEntry"),
            ],
        );
        let oracle = config.verification_oracle;
        let of_oracle = |text: String| if oracle { text } else { String::new() };
        let kind = match config.credit_type {
            CarbonCreditType::Reduction => "reduction of emissions",
            CarbonCreditType::Removal => "removal of carbon",
            CarbonCreditType::RenewableEnergy => "renewable energy",
            CarbonCreditType::NatureBased => "nature-based solutions",
        };
        Ok(register(
            contract_name,
            include_str!("carbon.sol"),
            &[("attested", oracle), ("retire", config.retirement_tracking)],
            &[
                ("__ATTESTED__\n", attested.base),
                ("__KIND__", kind),
                (
                    "__BASE__",
                    if oracle { "is AttestedStatements " } else { "" },
                ),
                ("__CO2__", &config.co2_per_token.to_string()),
                (
                    "__DECLARATION__\n",
                    &of_oracle(statement.declaration() + "\n"),
                ),
                ("__REQUIRE__\n", &of_oracle(statement.require())),
                ("__PARAMETER__", attested.parameter),
                ("__INITIALIZER__", &attested.initializer),
            ],
        ))
    }

    /// Generates a register of readings that sensors send, which the admin has
    /// authorized. A reading above `alert_threshold` raises an alert.
    ///
    /// - `data_validation`: a reading counts once a registered signer
    ///   (`oracle_address`, or the constructor's argument) has confirmed it
    ///   with an EIP-712 statement. Without it `oracle_address` is not used.
    /// - `realtime_monitoring`: the contract tells whether a sensor has sent
    ///   something lately.
    ///
    /// # Errors
    ///
    /// An error for other platforms than Solidity, a name that is no
    /// identifier and an invalid oracle address.
    pub fn generate_iot_sensor_contract(
        &self,
        contract_name: &str,
        config: &IoTSensorConfig,
    ) -> ChainResult<GeneratedContract> {
        checked(self, "IoT sensor contracts", contract_name)?;
        let attested = Attested::new(contract_name, config.oracle_address.as_deref())?;
        let statement = Statement::new(
            "ReadingCheck",
            1,
            &[
                ("uint256", "readingId", "readingId"),
                ("address", "sensor", "reading.sensor"),
                ("int256", "value", "reading.value"),
                ("uint256", "timestamp", "reading.timestamp"),
            ],
        );
        let validated = config.data_validation;
        let of_oracle = |text: String| if validated { text } else { String::new() };
        let kind = match config.sensor_type {
            IoTSensorType::AirQuality => "air quality",
            IoTSensorType::WaterQuality => "water quality",
            IoTSensorType::Temperature => "temperature",
            IoTSensorType::Emissions => "emissions",
            IoTSensorType::EnergyConsumption => "energy consumption",
        };
        Ok(register(
            contract_name,
            include_str!("iot.sol"),
            &[
                ("validated", validated),
                ("live", config.realtime_monitoring),
            ],
            &[
                ("__ATTESTED__\n", attested.base),
                ("__KIND__", kind),
                (
                    "__BASE__",
                    if validated {
                        "is AttestedStatements "
                    } else {
                        ""
                    },
                ),
                ("__THRESHOLD__", &config.alert_threshold.to_string()),
                (
                    "__DECLARATION__\n",
                    &of_oracle(statement.declaration() + "\n"),
                ),
                ("__REQUIRE__\n", &statement.require()),
                (
                    "__PARAMETER__",
                    if validated { attested.parameter } else { "" },
                ),
                ("__INITIALIZER__", &of_oracle(attested.initializer + " ")),
            ],
        ))
    }

    /// Generates a register of environmental figures that reporters enter,
    /// whom the admin names.
    ///
    /// - `auto_compliance`: the contract tells whether the last report of a
    ///   metric is within its limit. Without a report in the last
    ///   `reporting_interval` seconds the answer is no.
    /// - `alerts_enabled`: a report outside the limit, and the first one within
    ///   it again, raise an event.
    ///
    /// With either, the constructor takes the limit of each metric: the most
    /// that is allowed, or the least for the biodiversity index.
    ///
    /// # Errors
    ///
    /// An error for other platforms than Solidity, a name that is no
    /// identifier, no metrics, a metric that is there twice, and an interval of
    /// 0.
    pub fn generate_environmental_monitoring_contract(
        &self,
        contract_name: &str,
        config: &EnvironmentalMonitoringConfig,
    ) -> ChainResult<GeneratedContract> {
        checked(self, "environmental monitoring contracts", contract_name)?;
        if config.metrics.is_empty() {
            return refuse("there are no metrics to monitor");
        }
        if config.reporting_interval == 0 {
            return refuse("a reporting interval has to be at least a second");
        }
        let names: Vec<&str> = config
            .metrics
            .iter()
            .map(|metric| match metric {
                EnvironmentalMetric::CarbonEmissions => "CarbonEmissions",
                EnvironmentalMetric::WaterUsage => "WaterUsage",
                EnvironmentalMetric::EnergyConsumption => "EnergyConsumption",
                EnvironmentalMetric::WasteProduction => "WasteProduction",
                EnvironmentalMetric::BiodiversityIndex => "BiodiversityIndex",
            })
            .collect();
        distinct("metric", &names)?;
        let least = config
            .metrics
            .contains(&EnvironmentalMetric::BiodiversityIndex);
        Ok(register(
            contract_name,
            include_str!("environmental.sol"),
            &[
                ("compliance", config.auto_compliance),
                ("alerts", config.alerts_enabled),
                ("limits", config.auto_compliance || config.alerts_enabled),
                ("least", least),
            ],
            &[
                ("__METRICS__", &names.join(", ")),
                ("__INTERVAL__", &config.reporting_interval.to_string()),
                (
                    "__LEAST__",
                    if least {
                        "; the least for the biodiversity index"
                    } else {
                        ""
                    },
                ),
                ("__COUNT__", &names.len().to_string()),
            ],
        ))
    }

    /// Generates a register of impacts on nature and of the areas that make up
    /// for them: `offset_ratio.0` units for each `offset_ratio.1` of impact,
    /// rounded up.
    ///
    /// - `verification_enabled`: an offset counts once a registered signer, the
    ///   constructor's argument, has confirmed it with an EIP-712 statement.
    ///   Otherwise the admin enters the offsets.
    /// - `habitat_tracking`: an offset has to be of the same habitat.
    /// - `species_monitoring`: on one of the areas at least as many species
    ///   have to be found as at the place of the impact.
    ///
    /// # Errors
    ///
    /// An error for other platforms than Solidity, a name that is no
    /// identifier and for a ratio with a 0.
    pub fn generate_biodiversity_offset_contract(
        &self,
        contract_name: &str,
        config: &BiodiversityOffsetConfig,
    ) -> ChainResult<GeneratedContract> {
        checked(self, "biodiversity offset contracts", contract_name)?;
        let (units, per) = config.offset_ratio;
        if units == 0 || per == 0 {
            return refuse(format!("an offset ratio of {units}:{per}"));
        }
        let verified = config.verification_enabled;
        let attested = Attested::new(contract_name, None)?;
        let mut fields = vec![
            ("uint256", "offsetId", "offsetId"),
            ("uint256", "impactId", "offsets[offsetId].impactId"),
            ("uint256", "area", "offsets[offsetId].area"),
        ];
        let (mut parameters, mut values) = (String::new(), String::new());
        if config.species_monitoring {
            fields.push(("uint256", "speciesCount", "offsets[offsetId].speciesCount"));
            parameters.push_str(", uint256 speciesCount");
            values.push_str(", speciesCount");
        }
        if config.habitat_tracking {
            fields.push(("bytes32", "habitat", "offsets[offsetId].habitat"));
            parameters.push_str(", bytes32 habitat");
            values.push_str(", habitat");
        }
        let statement = Statement::new("OffsetCheck", 1, &fields);
        let of_signer = |text: String| if verified { text } else { String::new() };
        Ok(register(
            contract_name,
            include_str!("biodiversity.sol"),
            &[
                ("verified", verified),
                ("species", config.species_monitoring),
                ("habitat", config.habitat_tracking),
            ],
            &[
                ("__ATTESTED__\n", attested.base),
                ("__RATIO0__", &units.to_string()),
                ("__RATIO1__", &per.to_string()),
                (
                    "__BASE__",
                    if verified {
                        "is AttestedStatements "
                    } else {
                        ""
                    },
                ),
                (
                    "__DECLARATION__\n",
                    &of_signer(statement.declaration() + "\n"),
                ),
                ("__REQUIRE__\n", &statement.require()),
                (
                    "__PARAMETER__",
                    if verified { attested.parameter } else { "" },
                ),
                ("__INITIALIZER__", &of_signer(attested.initializer + " ")),
                ("__FIELDS__", &parameters),
                ("__VALUES__", &values),
            ],
        ))
    }

    /// Generates a register that follows batches of material from their
    /// production over use and collection to recycling or disposal.
    ///
    /// The admin names who may bring a batch into which stage; a batch goes on
    /// only in this order, by its holder or by whom the holder has offered it.
    ///
    /// - `material_tracking`: weights and recycling rates per material.
    /// - `recycling_verification`: recycled is what a verifier, not the holder,
    ///   states. Otherwise it is the whole batch, once it is in recycling.
    /// - `lifecycle_tracking`: the stages of a batch with their times.
    /// - `supply_chain_transparency`: the holders of a batch with their times.
    ///
    /// # Errors
    ///
    /// An error for other platforms than Solidity and a name that is no
    /// identifier.
    pub fn generate_circular_economy_contract(
        &self,
        contract_name: &str,
        config: &CircularEconomyConfig,
    ) -> ChainResult<GeneratedContract> {
        checked(self, "circular economy contracts", contract_name)?;
        let (history, chain) = (config.lifecycle_tracking, config.supply_chain_transparency);
        Ok(register(
            contract_name,
            include_str!("circular.sol"),
            &[
                ("types", config.material_tracking),
                ("verify", config.recycling_verification),
                ("history", history),
                ("chain", chain),
                ("record", history || chain),
            ],
            &[],
        ))
    }

    /// Generates a register of virtual property as tokens of ERC-721, which
    /// the deployer, its registrar, creates.
    ///
    /// - `rental_enabled`: owners rent property out by the day; the tenant is
    ///   the user of ERC-4907, and the owner gets the rent.
    /// - `subdivision_enabled`: an owner can replace a property by its parts.
    /// - `cross_platform`: an owner states under which name other platforms
    ///   show the property. To bring the token itself to another chain, see
    ///   [`Self::generate_metaverse_portability_contract`].
    ///
    /// The contract imports version 5 of the OpenZeppelin contracts.
    ///
    /// # Errors
    ///
    /// An error for other platforms than Solidity and a name that is no
    /// identifier.
    pub fn generate_virtual_property_contract(
        &self,
        contract_name: &str,
        config: &VirtualPropertyConfig,
    ) -> ChainResult<GeneratedContract> {
        checked(self, "virtual property contracts", contract_name)?;
        let kind = match config.property_type {
            VirtualPropertyType::Land => "land",
            VirtualPropertyType::Building => "buildings",
            VirtualPropertyType::DigitalArt => "digital art",
            VirtualPropertyType::VirtualGoods => "goods",
            VirtualPropertyType::Wearables => "wearables",
        };
        Ok(register(
            contract_name,
            include_str!("property.sol"),
            &[
                ("rental", config.rental_enabled),
                ("subdivision", config.subdivision_enabled),
                ("platforms", config.cross_platform),
            ],
            &[
                ("__KIND__", kind),
                (
                    "__RENTAL_BASE__",
                    if config.rental_enabled {
                        ", ReentrancyGuard, IERC4907"
                    } else {
                        ""
                    },
                ),
            ],
        ))
    }

    /// Generates a contract that brings tokens of ERC-721 from one metaverse
    /// platform to another and back.
    ///
    /// One such contract stands on the chain of each platform. The original is
    /// locked in one while a representation exists in the other; a message goes
    /// through a messenger with the interface of
    /// [`Self::generate_cross_chain_message_passing`], whose address the constructor
    /// takes. The owner names the contracts of the other platforms.
    ///
    /// - `platforms`: the platforms between which tokens can move. They are
    ///   names for such contracts: nothing here speaks to Decentraland or The
    ///   Sandbox, which show the representations only if they want to.
    /// - `metadata_preservation`: the address of the description goes along.
    /// - `format_conversion`: the owner can name a contract that converts it for
    ///   the receiving platform.
    ///
    /// The contract imports version 5 of the OpenZeppelin contracts.
    ///
    /// # Errors
    ///
    /// An error for other platforms than Solidity, a name that is no
    /// identifier, fewer than two platforms or one that is there twice,
    /// `format_conversion` without `metadata_preservation`, and without
    /// `bridge_enabled`: nothing is left then.
    pub fn generate_metaverse_portability_contract(
        &self,
        contract_name: &str,
        config: &MetaversePortabilityConfig,
    ) -> ChainResult<GeneratedContract> {
        checked(self, "metaverse portability contracts", contract_name)?;
        if !config.bridge_enabled {
            return refuse("nothing is left of this contract without bridge_enabled");
        }
        if config.format_conversion && !config.metadata_preservation {
            return refuse("format_conversion needs the metadata (metadata_preservation)");
        }
        if config.platforms.len() < 2 {
            return refuse("assets can move between two platforms or more");
        }
        let names: Vec<&str> = config
            .platforms
            .iter()
            .map(|platform| match platform {
                MetaversePlatform::Decentraland => "Decentraland",
                MetaversePlatform::TheSandbox => "TheSandbox",
                MetaversePlatform::SomniumSpace => "SomniumSpace",
                MetaversePlatform::Cryptovoxels => "Cryptovoxels",
                MetaversePlatform::Custom => "Custom",
            })
            .collect();
        distinct("platform", &names)?;
        let platforms: String = names
            .iter()
            .map(|name| format!("        supportedPlatforms[uint8(Platform.{name})] = true;\n"))
            .collect();
        Ok(register(
            contract_name,
            include_str!("metaverse.sol"),
            &[
                ("metadata", config.metadata_preservation),
                ("convert", config.format_conversion),
            ],
            &[("__PLATFORMS__", &platforms)],
        ))
    }

    /// Generates a register of avatars, one per account, with the rights in
    /// `rights`:
    ///
    /// - `Identity`: a salted hash of what identifies the avatar, which no
    ///   other one can have;
    /// - `Commercial`: licences until a point in time;
    /// - `Privacy`: who may get the private data, which stay off the chain;
    /// - `Portability`: the avatar can go to another account.
    ///
    /// With `reputation_tracking`, raters whom the admin names change a score
    /// by at most 10 points a day each, never that of their own avatar, and
    /// each change stays readable. With `cross_platform_identity` and
    /// `biometric_binding`, a registered signer, the constructor's argument,
    /// confirms accounts on other platforms, and that a biometric template is
    /// the owner's, with EIP-712 statements.
    ///
    /// # Errors
    ///
    /// An error for other platforms than Solidity and a name that is no
    /// identifier.
    pub fn generate_avatar_rights_contract(
        &self,
        contract_name: &str,
        config: &AvatarRightsConfig,
    ) -> ChainResult<GeneratedContract> {
        checked(self, "avatar rights contracts", contract_name)?;
        let has = |right: AvatarRightType| config.rights.contains(&right);
        let attested = config.cross_platform_identity || config.biometric_binding;
        let signer = Attested::new(contract_name, None)?;
        let platform = Statement::new(
            "PlatformAccount",
            2,
            &[
                ("uint256", "avatarId", "avatarId"),
                ("bytes32", "platform", "platform"),
                ("address", "owner", "msg.sender"),
                ("bytes32", "account", "account"),
            ],
        );
        let biometric = Statement::new(
            "BiometricMatch",
            1,
            &[
                ("uint256", "avatarId", "avatarId"),
                ("address", "owner", "msg.sender"),
                ("bytes32", "template", "template"),
            ],
        );
        let mut declarations = String::new();
        if config.cross_platform_identity {
            declarations.push_str(&platform.declaration());
        }
        if config.biometric_binding {
            declarations.push_str(&biometric.declaration());
        }
        if attested {
            declarations.push('\n');
        }
        let of_signer = |text: String| if attested { text } else { String::new() };
        Ok(register(
            contract_name,
            include_str!("avatar.sol"),
            &[
                ("attested", attested),
                ("identity", has(AvatarRightType::Identity)),
                ("commercial", has(AvatarRightType::Commercial)),
                ("privacy", has(AvatarRightType::Privacy)),
                ("portability", has(AvatarRightType::Portability)),
                ("platforms", config.cross_platform_identity),
                ("biometric", config.biometric_binding),
                ("reputation", config.reputation_tracking),
            ],
            &[
                ("__ATTESTED__\n", signer.base),
                (
                    "__BASE__",
                    if attested {
                        "is AttestedStatements "
                    } else {
                        ""
                    },
                ),
                ("__DECLARATIONS__\n", &declarations),
                (
                    "__PARAMETER__",
                    if attested { signer.parameter } else { "" },
                ),
                ("__INITIALIZER__", &of_signer(signer.initializer + " ")),
                ("__REQUIRE_PLATFORM__\n", &platform.require()),
                ("__REQUIRE_BIOMETRIC__\n", &biometric.require()),
            ],
        ))
    }
}

/// # Errors
///
/// An error for a name that is there twice.
fn distinct(what: &str, names: &[&str]) -> ChainResult<()> {
    for (at, name) in names.iter().enumerate() {
        if names[..at].contains(name) {
            return refuse(format!("the {what} {name} is there twice"));
        }
    }
    Ok(())
}
