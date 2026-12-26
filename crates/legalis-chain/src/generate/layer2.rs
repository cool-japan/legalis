//! Additions to a contract for a rollup, where the data of a call costs more
//! than its execution.

use super::source_reports::tidy;
use crate::contractgenerator_type::ContractGenerator;
use crate::evm::{hex_literal, keccak};
use crate::functions::ChainResult;
use crate::solidity::ast::FunctionKind;
use crate::solidity::check_language;
use crate::solidity::interface::interface;
use crate::solidity::scope::Sources;
use crate::types::Layer2Config;
use crate::types_19::{ChainError, GeneratedContract, Layer2Platform, TargetPlatform};

const MULTICALL: &str = "
    /// @notice Make several calls of this contract in one transaction
    /// @dev Each has the same sender, and all of them are undone if one fails
    function multicall(bytes[] calldata calls) external returns (bytes[] memory results) {
        results = new bytes[](calls.length);
        for (uint256 i = 0; i < calls.length; i++) {
            (bool success, bytes memory result) = address(this).delegatecall(calls[i]);
            if (!success) {
                require(result.length > 0, \"Call failed\");
                assembly { revert(add(result, 32), mload(result)) }
            }
            results[i] = result;
        }
    }
";

const UNPACK: &str = "
    /// @notice How the data of a compressed call starts
    bytes4 public constant COMPRESSED_CALLDATA = __MARKER__;

    /// @notice Make the call that the compressed data stand for
    /// @dev After the marker, a zero byte and a number stand for that many zero bytes, and every
    /// other byte for itself
    fallback(bytes calldata packed) external payable returns (bytes memory) {
        require(packed.length > 4 && bytes4(packed[:4]) == COMPRESSED_CALLDATA, \"Unknown function\");
        bytes memory data = _unpack(packed[4:]);
        require(data.length >= 4 && bytes4(data) != COMPRESSED_CALLDATA, \"Not a call\");
        (bool success, bytes memory result) = address(this).delegatecall(data);
        if (!success) {
            require(result.length > 0, \"Call failed\");
            assembly { revert(add(result, 32), mload(result)) }
        }
        return result;
    }

    function _unpack(bytes calldata packed) private pure returns (bytes memory data) {
        uint256 length = 0;
        for (uint256 i = 0; i < packed.length; i++) {
            if (packed[i] == 0) {
                require(++i < packed.length && packed[i] != 0, \"Malformed data\");
                length += uint8(packed[i]);
            } else {
                length++;
            }
        }
        // New memory is zero already.
        data = new bytes(length);
        uint256 at = 0;
        for (uint256 i = 0; i < packed.length; i++) {
            if (packed[i] == 0) {
                at += uint8(packed[++i]);
            } else {
                data[at++] = packed[i];
            }
        }
    }
";

/// How the data of a compressed call starts: the first bytes of
/// `keccak256("legalis.calldata.v1")`.
fn marker() -> [u8; 4] {
    let hash = keccak(b"legalis.calldata.v1");
    [hash[0], hash[1], hash[2], hash[3]]
}

/// The compressed form of the data of a call, for a contract that
/// [`ContractGenerator::generate_layer2_optimized`] wrote with
/// `calldata_compression`. Runs of zero bytes, of which the arguments of a call
/// mostly consist, take two bytes each.
///
/// ```
/// use legalis_chain::compress_calldata;
///
/// // checkEligibility(18)
/// let mut call = vec![0x12, 0x34, 0x56, 0x78];
/// call.extend([0; 31]);
/// call.push(18);
/// assert_eq!(compress_calldata(&call).len(), 4 + 4 + 2 + 1);
/// ```
#[must_use]
pub fn compress_calldata(data: &[u8]) -> Vec<u8> {
    let mut out = marker().to_vec();
    let mut zeros: u8 = 0;
    for byte in data {
        if *byte == 0 && zeros < u8::MAX {
            zeros += 1;
            continue;
        }
        if zeros > 0 {
            out.extend([0, zeros]);
            zeros = 0;
        }
        if *byte == 0 {
            zeros = 1;
        } else {
            out.push(*byte);
        }
    }
    if zeros > 0 {
        out.extend([0, zeros]);
    }
    out
}

impl ContractGenerator {
    /// A Solidity contract with additions that save data on a rollup.
    ///
    /// - `batch_transactions`: the function `multicall`, for several calls in
    ///   one transaction.
    /// - `calldata_compression`: the contract also takes calls in the form of
    ///   [`compress_calldata`]. Rollups compress what they publish themselves,
    ///   so measure whether it saves anything on yours.
    /// - `optimizations`: parameters are read from the call data in place, and
    ///   what nothing uses is removed.
    ///
    /// The platform of the result is that of the configuration, where this
    /// crate has it, and Solidity for Optimism and Arbitrum; the additions are
    /// the same for all of them. The result is named `<name>_L2`, the contract
    /// in it keeps its name.
    ///
    /// # Errors
    ///
    /// An error for a configuration without any of the three, for a source that
    /// is not Solidity or cannot be read, and for a contract that has a
    /// `multicall` or a fallback function already.
    pub fn generate_layer2_optimized(
        &self,
        config: &Layer2Config,
        base_contract: &GeneratedContract,
    ) -> ChainResult<GeneratedContract> {
        check_language(base_contract, "a contract for a rollup")?;
        let refuse = |why: String| Err(ChainError::GenerationError(why));
        if !(config.optimizations || config.calldata_compression || config.batch_transactions) {
            return refuse("no addition for the rollup is asked for".to_string());
        }
        let mut contract = base_contract.clone();
        let mut header = format!("// For {:?}:\n", config.platform);
        if config.optimizations {
            let (source, changes) = tidy(base_contract)?;
            contract.source = source;
            if changes.is_empty() {
                header.push_str("// - nothing found to save in the functions\n");
            }
            for change in changes {
                header.push_str(&format!("// - {}\n", crate::ident::comment(&change)));
            }
        }
        let sources = Sources::read([&contract], "a contract for a rollup")?;
        let id = sources.main(0)?;
        let found = interface(&sources, id)?;
        let mut additions = String::new();
        if config.batch_transactions {
            if found.named("multicall").next().is_some() {
                return refuse(format!("{} has a multicall already", contract.name));
            }
            header.push_str("// - multicall: several calls in one transaction\n");
            additions.push_str(MULTICALL);
        }
        if config.calldata_compression {
            let taken = sources.lineage(id)?.order.iter().any(|id| {
                let functions = &sources.contract(*id).members.functions;
                functions.iter().any(|f| f.kind == FunctionKind::Fallback)
            });
            if taken {
                return refuse(format!(
                    "{} has a fallback function already, which compressed calls need",
                    contract.name
                ));
            }
            if let Some(entry) = found.by_selector(marker()) {
                return refuse(format!(
                    "{} has the selector that marks compressed calls",
                    entry.signature
                ));
            }
            header.push_str("// - fallback: calls with compressed data\n");
            additions.push_str(&UNPACK.replace("__MARKER__", &hex_literal(&marker())));
        }
        let close = sources.contract(id).close;
        let source = format!(
            "{header}{}{additions}{}",
            &contract.source[..close],
            &contract.source[close..]
        );
        Ok(GeneratedContract {
            name: format!("{}_L2", base_contract.name),
            source,
            platform: match config.platform {
                Layer2Platform::ZkSyncEra => TargetPlatform::ZkSyncEra,
                Layer2Platform::PolygonZkEvm => TargetPlatform::PolygonZkEvm,
                Layer2Platform::Base => TargetPlatform::Base,
                Layer2Platform::Optimism | Layer2Platform::Arbitrum => TargetPlatform::Solidity,
            },
            // The interface has changed.
            abi: None,
            deployment_script: None,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn config(optimizations: bool, compression: bool, batch: bool) -> Layer2Config {
        Layer2Config {
            optimizations,
            calldata_compression: compression,
            batch_transactions: batch,
            ..Layer2Config::default()
        }
    }

    pub(crate) fn sample(base: &GeneratedContract) -> GeneratedContract {
        ContractGenerator::new(TargetPlatform::Solidity)
            .generate_layer2_optimized(&config(true, true, true), base)
            .unwrap()
    }

    fn unpack(packed: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut bytes = packed[4..].iter();
        while let Some(byte) = bytes.next() {
            match byte {
                0 => out.resize(out.len() + usize::from(*bytes.next().unwrap()), 0),
                byte => out.push(*byte),
            }
        }
        out
    }

    #[test]
    fn compressed_calls_are_the_same_calls() {
        let mut samples = vec![vec![], vec![0], vec![1, 0, 2], vec![0; 255], vec![0; 256]];
        samples.push([vec![7], vec![0; 700], vec![8, 0]].concat());
        samples.push((0..=255).collect());
        for data in samples {
            let packed = compress_calldata(&data);
            assert_eq!(packed[..4], marker());
            assert_eq!(unpack(&packed), data);
        }
    }

    #[test]
    fn additions_are_those_that_were_asked_for() {
        let g = ContractGenerator::new(TargetPlatform::Solidity);
        let base = |source: &str| GeneratedContract {
            name: "Case".to_string(),
            source: source.to_string(),
            platform: TargetPlatform::Solidity,
            abi: None,
            deployment_script: None,
        };
        let plain = base("contract Case { function f() external {} } // end");
        let of = |c: &Layer2Config, b: &GeneratedContract| g.generate_layer2_optimized(c, b);
        assert!(of(&config(false, false, false), &plain).is_err());
        let batch = of(&config(false, false, true), &plain).unwrap().source;
        assert!(batch.contains("function multicall(") && !batch.contains("fallback("));
        assert!(batch.ends_with("} // end"));
        let packed = of(&config(false, true, false), &plain).unwrap().source;
        assert!(!packed.contains("multicall") && packed.contains("fallback("));
        for taken in [
            "contract Case { function multicall(bytes[] calldata) external {} }",
            "contract Case { fallback() external {} }",
            "contract Base { fallback() external {} } contract Case is Base {}",
        ] {
            assert!(
                of(&config(true, true, true), &base(taken)).is_err(),
                "{taken}"
            );
        }
        let mut vyper = plain.clone();
        vyper.platform = TargetPlatform::Vyper;
        assert!(of(&config(true, true, true), &vyper).is_err_and(|e| e.is_unsupported()));
    }
}
