//! Statuses that authorities attest and other jurisdictions recognise.

use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::generate::{SOLIDITY_HEAD, compose, contract, insert, only_solidity};
use crate::ident::checked_name;
use crate::types::{LegalStatusType, PortableLegalStatusConfig};
use crate::types_19::{ChainError, GeneratedContract, TargetPlatform};

const ATTEST_STATE: &str = r#"    mapping(address => bool) public trustedAuthorities;
    /// @notice How often a status was issued to a holder; an attestation counts for one issue
    mapping(address => uint256) public issueCount;
    mapping(bytes32 => mapping(address => bool)) public hasAttested;
    mapping(bytes32 => address[]) private _attesters;
    mapping(address => bytes32) private _issuedKey;
    uint256 public constant MIN_ATTESTATIONS = __MINIMUM__;
"#;
const BORDER_STATE: &str = r#"    /// @notice From which jurisdiction to which a status is recognised
    mapping(string => mapping(string => bool)) public recognitionRegistry;
"#;
const ATTEST_EVENTS: &str = r#"    event AuthoritySet(address indexed authority, bool trusted);
    event AttestationAdded(address indexed holder, address indexed authority, bytes32 indexed key);
"#;
const BORDER_EVENTS: &str = r#"    event CrossBorderRecognitionSet(string fromJurisdiction, string toJurisdiction, bool recognized);
"#;
const ISSUE: &str = r#"        bytes32 key = attestationKey(holder, statusHash, validityPeriod, jurisdiction);
        require(attestationCount(key) >= MIN_ATTESTATIONS, "Insufficient attestations");
        issueCount[holder] += 1;
        _issuedKey[holder] = key;
"#;

impl ContractGenerator {
    /// Generates a contract that records one legal status per holder.
    ///
    /// With `require_attestations` anyone can have a status issued that
    /// `min_attestations` different trusted authorities attested exactly as
    /// it is: holder, hash, validity and jurisdiction, for one issue. Without
    /// it the admin, who deployed the contract, issues statuses. The admin
    /// and the authorities that attested a status can revoke it. After its
    /// end another one can be issued. With `cross_border` the admin keeps a
    /// register of which jurisdiction recognises statuses of which other one.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for a name that is no identifier and
    /// for required attestations of which none is needed; an error that
    /// [`ChainError::is_unsupported`] recognises for other platforms than
    /// Solidity.
    pub fn generate_portable_legal_status_contract(
        &self,
        contract_name: &str,
        config: &PortableLegalStatusConfig,
    ) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "Portable legal status contracts")?;
        checked_name("contract name", contract_name)?;
        let attested = config.require_attestations;
        if attested && config.min_attestations == 0 {
            return Err(ChainError::GenerationError(
                "attestations are required, but min_attestations is 0".to_string(),
            ));
        }
        let status_type = match config.status_type {
            LegalStatusType::Citizenship => "Citizenship",
            LegalStatusType::Residency => "Residency",
            LegalStatusType::ProfessionalLicense => "Professional License",
            LegalStatusType::Education => "Educational Credentials",
            LegalStatusType::MaritalStatus => "Marital Status",
        };
        let pick =
            |wanted: bool, yes: &'static str, no: &'static str| if wanted { yes } else { no };
        let state = [
            pick(attested, ATTEST_STATE, ""),
            pick(config.cross_border, BORDER_STATE, ""),
        ]
        .concat();
        let events = [
            pick(attested, ATTEST_EVENTS, ""),
            pick(config.cross_border, BORDER_EVENTS, ""),
        ]
        .concat();
        let text = compose(
            &format!("{SOLIDITY_HEAD}{}", include_str!("status.sol")),
            &[
                ("__TYPE__", status_type),
                (
                    "__WHO__",
                    pick(attested, "the trusted authorities say", "its admin says"),
                ),
                ("__STATE__\n", &state),
                ("__EVENTS__\n", &events),
                (
                    "__ATTEST__\n",
                    pick(attested, include_str!("status_attest.sol"), "\n"),
                ),
                (
                    "__ISSUE_NOTE__",
                    pick(attested, " that enough authorities attested", ""),
                ),
                ("__ISSUE_MODIFIER__", pick(attested, "", " onlyAdmin")),
                ("__ISSUE__", pick(attested, ISSUE, "")),
                (
                    "__REVOKE_NOTE__",
                    pick(
                        attested,
                        ": the admin or a trusted authority that attested it",
                        "",
                    ),
                ),
                (
                    "__MAY_REVOKE__",
                    pick(
                        attested,
                        "\n            msg.sender == admin\n                \
                         || (trustedAuthorities[msg.sender] && hasAttested[_issuedKey[holder]][msg.sender]),\n            \
                         \"Not authorized\"\n        ",
                        "msg.sender == admin, \"Not authorized\"",
                    ),
                ),
                (
                    "__BORDER__",
                    pick(config.cross_border, include_str!("status_border.sol"), ""),
                ),
                ("__MINIMUM__", &config.min_attestations.to_string()),
            ],
        );
        Ok(contract(
            contract_name.to_string(),
            insert(&text, &[("__NAME__", contract_name)]),
            TargetPlatform::Solidity,
            None,
        ))
    }
}
