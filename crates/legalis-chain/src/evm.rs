//! EVM primitives for the generators: function selectors, event topics and
//! storage slots, all on Keccak-256 of legalis-crypto.

use legalis_crypto::hash::keccak256;

use super::functions::ChainResult;
use super::types_19::ChainError;

/// `0x`-prefixed lower-case hexadecimal.
#[must_use]
pub fn hex_literal(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(2 + bytes.len() * 2);
    out.push_str("0x");
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Keccak-256 as a 32-byte array.
#[must_use]
pub fn keccak(data: &[u8]) -> [u8; 32] {
    *keccak256(data).as_bytes()
}

/// The four-byte selector of a function with a canonical signature, e.g.
/// `transfer(address,uint256)`.
///
/// ```
/// assert_eq!(
///     legalis_chain::evm::selector("transfer(address,uint256)").ok(),
///     Some([0xa9, 0x05, 0x9c, 0xbb])
/// );
/// ```
///
/// # Errors
///
/// [`ChainError::GenerationError`] when the text is not a canonical signature
/// (parameter names, spaces or a missing parameter list change the selector
/// silently, so they are refused).
pub fn selector(signature: &str) -> ChainResult<[u8; 4]> {
    check_signature(signature)?;
    let digest = keccak(signature.as_bytes());
    Ok([digest[0], digest[1], digest[2], digest[3]])
}

/// The first topic of an event with a canonical signature.
///
/// # Errors
///
/// As [`selector`].
pub fn event_topic(signature: &str) -> ChainResult<[u8; 32]> {
    check_signature(signature)?;
    Ok(keccak(signature.as_bytes()))
}

fn check_signature(signature: &str) -> ChainResult<()> {
    let refuse = || {
        ChainError::GenerationError(format!(
            "'{}' is not a canonical signature such as transfer(address,uint256)",
            legalis_core::text::comment_text(signature)
        ))
    };
    let (name, rest) = signature.split_once('(').ok_or_else(refuse)?;
    let mut chars = name.chars();
    let starts = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$');
    if !starts || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$') {
        return Err(refuse());
    }
    let mut depth = 1_usize;
    for (index, c) in rest.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 && index + 1 != rest.len() {
                    return Err(refuse());
                }
            }
            c if c.is_ascii_alphanumeric() || matches!(c, ',' | '[' | ']') => {}
            _ => return Err(refuse()),
        }
    }
    // `uint` and `int` are aliases; the ABI hashes `uint256` / `int256`.
    let alias = rest
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| matches!(word, "uint" | "int" | "fixed" | "ufixed"));
    if depth != 0 || alias {
        return Err(refuse());
    }
    Ok(())
}

/// The storage slot of an ERC-7201 namespace:
/// `keccak256(abi.encode(uint256(keccak256(id)) - 1)) & ~bytes32(uint256(0xff))`.
///
/// ```
/// // The example of the ERC-7201 specification.
/// assert_eq!(
///     legalis_chain::evm::hex_literal(&legalis_chain::evm::erc7201_slot("example.main")),
///     "0x183a6125c38840424c4a85fa12bab2ab606c4b6d0e7cc73c0c06ba5300eab500"
/// );
/// ```
#[must_use]
pub fn erc7201_slot(namespace: &str) -> [u8; 32] {
    let mut inner = keccak(namespace.as_bytes());
    for byte in inner.iter_mut().rev() {
        let (value, borrowed) = byte.overflowing_sub(1);
        *byte = value;
        if !borrowed {
            break;
        }
    }
    let mut slot = keccak(&inner);
    slot[31] = 0;
    slot
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_namespace_of_openzeppelin_has_its_slot() {
        // The constant in ERC20Upgradeable.sol of OpenZeppelin 5.
        assert_eq!(
            hex_literal(&erc7201_slot("openzeppelin.storage.ERC20")),
            "0x52c63247e1f47db19d5ce0460030c497f067ca4cebf71ba98eeadabe20bace00"
        );
    }

    #[test]
    fn known_selectors_and_topics() {
        assert_eq!(
            selector("balanceOf(address)").ok(),
            Some([0x70, 0xa0, 0x82, 0x31])
        );
        assert_eq!(
            event_topic("Transfer(address,address,uint256)")
                .map(|t| hex_literal(&t))
                .ok(),
            Some("0xddf252ad1be2c89b69c2b068fc378daa952ba7f163c4a11628f55a4df523b3ef".to_string())
        );
        assert!(selector("f((uint256,address)[],bytes)").is_ok());
    }

    #[test]
    fn signatures_that_are_not_canonical_are_refused() {
        for bad in [
            "",
            "transfer",
            "transfer(",
            "f(uint256))",
            "f()x",
            "transfer(address to)",
            "f(address, uint256)",
            "f(uint)",
            "1f()",
            "(uint256)",
        ] {
            assert!(selector(bad).is_err(), "{bad}");
        }
    }
}
