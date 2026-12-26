//! Solidity for particular chains and architectures: rollups, batches,
//! inheritance and the diamond pattern.

use legalis_core::Statute;

use super::effects::ETHER;
use super::solidity::{HEADER, check_function, name_of, parameter_list, requires, sorted};
use super::solidity_effect::SolidityEffect;
use super::{Checks, SOLIDITY_HEAD, contract, only_solidity, title};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::ident::{check_distinct_identifiers, checked_path};
use crate::lowering::dialect::Language;
use crate::lowering::lower;
use crate::types::BatchOperationConfig;
use crate::types_19::{ChainError, GeneratedContract, TargetPlatform};

/// The most facts of a batch check: each is an array on the stack of the
/// loop, next to its counters.
const MAX_BATCH_INPUTS: usize = 8;

/// Where OpenZeppelin 5 keeps the contracts that are often named without
/// their folder.
const FOLDERS: [(&str, &str); 8] = [
    ("AccessControl", "access"),
    ("Ownable", "access"),
    ("Ownable2Step", "access"),
    ("Multicall", "utils"),
    ("Nonces", "utils"),
    ("Pausable", "utils"),
    ("ReentrancyGuard", "utils"),
    ("ReentrancyGuardTransient", "utils"),
];

/// Contracts whose constructor takes values that no statute has.
const WITH_VALUES: [&str; 6] = [
    "EIP712",
    "ERC1155",
    "ERC20",
    "ERC721",
    "ERC2771Context",
    "TimelockController",
];

/// A rollup contract: `checkEligibility(age, income, ...)` and
/// `applyEffect(beneficiary)`.
fn rollup(
    statute: &Statute,
    platform: TargetPlatform,
    notice: &str,
    remark: &str,
) -> ChainResult<GeneratedContract> {
    let rule = lower(statute, "Solidity")?.with_age_and_income();
    let checks = Checks::new(Language::Solidity, rule);
    let name = name_of(statute);
    let source = format!(
        r#"{HEADER}/// @title {title}
/// @notice Auto-generated for {notice}
/// @dev {remark}
contract {name} {{
    event EligibilityChecked(address indexed entity, bool result);
    event EffectApplied(address indexed beneficiary, string effectType);

    address public immutable owner;
    mapping(address => bool) public eligible;

    constructor() {{
        owner = msg.sender;
    }}

    function checkEligibility({parameters}) public returns (bool) {{
{checks}        emit EligibilityChecked(msg.sender, true);
        return true;
    }}

{effect}}}
"#,
        title = title(statute),
        parameters = parameter_list(&checks, ", "),
        checks = requires(&checks)?,
        effect = SolidityEffect::new(statute, Some(ETHER))?.functions(true),
    );
    Ok(contract(name, source, platform, None))
}

impl ContractGenerator {
    /// Generates a Solidity contract for zkSync Era.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_zksync_era(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        rollup(
            statute,
            TargetPlatform::ZkSyncEra,
            "zkSync Era (zkEVM L2)",
            "Plain Solidity; compile with zksolc for zkSync Era",
        )
    }

    /// Generates a Solidity contract for Base.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_base(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        rollup(
            statute,
            TargetPlatform::Base,
            "Base (Coinbase L2)",
            "Plain Solidity for Base chain (Optimism stack)",
        )
    }

    /// Generates a Solidity contract for Polygon zkEVM.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_polygon_zkevm(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        rollup(
            statute,
            TargetPlatform::PolygonZkEvm,
            "Polygon zkEVM (zkEVM L2)",
            "Plain Solidity for Polygon zkEVM",
        )
    }

    /// Generates a Solidity contract for Scroll.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_scroll(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        rollup(
            statute,
            TargetPlatform::Scroll,
            "Scroll (zkEVM L2)",
            "Plain Solidity for Scroll",
        )
    }

    /// Generates a Solidity contract for Linea.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_linea(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        rollup(
            statute,
            TargetPlatform::Linea,
            "Linea (zkEVM L2)",
            "Plain Solidity for Linea",
        )
    }

    /// Generates a Solidity contract for an Avalanche subnet.
    ///
    /// A subnet chooses its own coin, so a payment is always made in a token.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_avalanche_subnet(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        let mut contract = self.solidity_with(statute, None, "")?;
        contract.platform = TargetPlatform::AvalancheSubnet;
        contract.source = contract.source.replacen(
            "/// @notice Auto-generated from Legalis-RS\n",
            "/// @notice Auto-generated for Avalanche Subnet\n",
            1,
        );
        Ok(contract)
    }

    /// The Solidity contract with batch functions.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`], and
    /// [`ChainError::GenerationError`] when a batch check would take more
    /// arrays than the EVM stack reaches.
    pub fn generate_solidity_with_batch(
        &self,
        statute: &Statute,
        config: &BatchOperationConfig,
    ) -> ChainResult<GeneratedContract> {
        let mut functions = String::new();
        if config.batch_eligibility {
            let checks = sorted(statute)?;
            let parameters = checks.parameters();
            if parameters.len() > MAX_BATCH_INPUTS {
                return Err(ChainError::GenerationError(format!(
                    "a batch check of {} facts exceeds the {MAX_BATCH_INPUTS} the EVM stack holds",
                    parameters.len()
                )));
            }
            let arrays: String = parameters
                .iter()
                .map(|(name, kind)| {
                    let kind = kind.trim_end_matches(" memory");
                    format!("        {kind}[] memory {name},\n")
                })
                .collect();
            let arguments = parameters
                .iter()
                .map(|(name, _)| format!("{name}[i]"))
                .collect::<Vec<_>>()
                .join(", ");
            functions.push_str(&format!(
                r#"
    /// @notice Batch eligibility check for gas optimization
    /// @dev Each array holds one fact of every entity
    /// @param count Number of entities
    /// @return results Array of eligibility results
    function batchCheckEligibility(
{arrays}        uint256 count
    ) public returns (bool[] memory results) {{
        require(count <= {max}, "Batch too large");
        results = new bool[](count);
        for (uint256 i = 0; i < count; i++) {{
            try this.checkEligibility({arguments}) returns (bool result) {{
                results[i] = result;
            }} catch {{
                results[i] = false;
            }}
        }}
    }}
"#,
                max = config.max_batch_size
            ));
        }
        if config.batch_effects {
            let effect = SolidityEffect::new(statute, Some(ETHER))?;
            functions.push_str(&effect.batch(config.max_batch_size));
        }
        self.solidity_with(statute, Some(ETHER), &functions)
    }

    /// A contract that inherits from OpenZeppelin contracts, each given by
    /// its path below `@openzeppelin/contracts/` (`access/Ownable`), or, for
    /// `Ownable`, `Pausable`, `AccessControl`, `ReentrancyGuard` and a few
    /// more, by its name alone.
    ///
    /// The deployer is the owner of an `Ownable`. What a base offers only to
    /// its heirs, as `Pausable` does with `_pause`, is not called: that is for
    /// the code that is added to the contract.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`], and
    /// [`ChainError::GenerationError`] for a base that is not such a path, is
    /// named twice, or is known to need values for its constructor.
    pub fn generate_solidity_with_inheritance(
        &self,
        statute: &Statute,
        base_contracts: &[&str],
    ) -> ChainResult<GeneratedContract> {
        let name = name_of(statute);
        let mut imports = String::new();
        let mut parents: Vec<&str> = Vec::new();
        for base in base_contracts {
            checked_path("base contract", base)?;
            let parent = base.rsplit('/').next().unwrap_or(base);
            let refuse = |why: &str| {
                Err(ChainError::GenerationError(format!(
                    "the base contract {parent} {why}"
                )))
            };
            if WITH_VALUES.contains(&parent) {
                return refuse("needs values for its constructor");
            }
            if parents.contains(&parent) {
                return refuse("is named twice");
            }
            let folder = FOLDERS
                .iter()
                .find(|(name, _)| name == base)
                .map(|(_, folder)| format!("{folder}/"))
                .unwrap_or_default();
            imports.push_str(&format!(
                "import \"@openzeppelin/contracts/{folder}{base}.sol\";\n"
            ));
            parents.push(parent);
        }
        let inheritance = if parents.is_empty() {
            String::new()
        } else {
            format!(" is {}", parents.join(", "))
        };
        // The one base whose constructor takes a value that is known here.
        let initializer = if parents.contains(&"Ownable") || parents.contains(&"Ownable2Step") {
            " Ownable(msg.sender)"
        } else {
            ""
        };
        let source = format!(
            r#"{HEADER}{imports}
/// @title {title}
/// @notice Auto-generated from Legalis-RS with inheritance
contract {name}{inheritance} {{
    /// @notice Emitted when eligibility is checked
    event EligibilityChecked(address indexed entity, bool result);

    /// @notice Initialize the contract
    constructor(){initializer} {{}}

    /// @notice Check eligibility based on conditions
{check}}}
"#,
            title = title(statute),
            check = check_function(&sorted(statute)?, "checkEligibility")?,
        );
        Ok(contract(name, source, self.platform, None))
    }

    /// The facets of a diamond (EIP-2535), one per statute, and their
    /// storage library.
    ///
    /// [`Self::generate_diamond_proxy`] writes the diamond itself,
    /// the contract that is called.
    ///
    /// Each facet's functions carry the name of its statute, since two
    /// facets of a diamond cannot share a selector. A check does not write
    /// the eligibility: only the owner in the diamond's storage does, and a
    /// diamond that has set none accepts no one.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`], and
    /// [`ChainError::GenerationError`] when two statutes share a name.
    pub fn generate_solidity_diamond(
        &self,
        statutes: &[Statute],
    ) -> ChainResult<Vec<GeneratedContract>> {
        check_distinct_identifiers(
            TargetPlatform::Solidity,
            statutes.iter().map(|s| s.id.as_str()),
        )?;
        let storage = format!(
            r#"{HEADER}/// @title DiamondStorage
/// @notice Central storage for diamond pattern
library DiamondStorage {{
    bytes32 constant DIAMOND_STORAGE_POSITION = keccak256("diamond.storage");

    struct Storage {{
        mapping(address => bool) eligible;
        mapping(bytes4 => address) facets;
        /// @dev Set by the diamond's constructor; the facets only read it
        address owner;
        /// @dev Every selector in `facets`, for the loupe
        bytes4[] selectors;
    }}

    function diamondStorage() internal pure returns (Storage storage ds) {{
        bytes32 position = DIAMOND_STORAGE_POSITION;
        assembly {{
            ds.slot := position
        }}
    }}
}}
"#
        );
        let mut contracts = vec![contract(
            "DiamondStorage".to_string(),
            storage,
            self.platform,
            None,
        )];
        for statute in statutes {
            let name = name_of(statute);
            let facet = format!("{name}Facet");
            let source = format!(
                r#"{HEADER}import "./DiamondStorage.sol";

/// @title {facet}
/// @notice Facet for {title}
contract {facet} {{
    event EligibilityChecked(address indexed entity, bool result);
    event EligibilitySet(address indexed entity, bool eligible);

{check}
    /// @notice Record the eligibility of an entity
    /// @dev Only the owner in the diamond's storage; a check never records
    function setEligible{name}(address entity, bool eligible) external {{
        DiamondStorage.Storage storage ds = DiamondStorage.diamondStorage();
        require(msg.sender == ds.owner, "Only owner");
        ds.eligible[entity] = eligible;
        emit EligibilitySet(entity, eligible);
    }}
}}
"#,
                title = title(statute),
                check = check_function(&sorted(statute)?, &format!("checkEligibility{name}"))?,
            );
            contracts.push(contract(facet, source, self.platform, None));
        }
        Ok(contracts)
    }

    /// The diamond (EIP-2535) for the facets of [`Self::generate_diamond`]: a
    /// proxy with `diamondCut`, the loupe functions and an owner, that hands
    /// every other call to the facet of its selector.
    ///
    /// Its constructor takes the owner and the first facets, each with its
    /// address and the selectors it answers
    /// (`HousingFacet.checkEligibilityHousing.selector`). It imports
    /// `DiamondStorage.sol`, the first contract of [`Self::generate_diamond`].
    ///
    /// # Errors
    ///
    /// An error for a platform other than Solidity.
    pub fn generate_diamond_proxy(&self) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "a diamond")?;
        let source = format!("{SOLIDITY_HEAD}{}", include_str!("diamond.sol"));
        Ok(contract("Diamond".to_string(), source, self.platform, None))
    }
}
