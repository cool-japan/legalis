//! A library that is deployed once and linked to the contracts that use it.

use super::{SOLIDITY_HEAD, contract, only_solidity};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::ident::checked_name;
use crate::types_19::GeneratedContract;

impl ContractGenerator {
    /// Generates a library with external functions, which one deployment
    /// serves to every contract that is linked to it, and a script for
    /// Hardhat that deploys it and links the contracts that a file lists.
    ///
    /// # Errors
    ///
    /// An unsupported error for other platforms than Solidity, and an error
    /// for a name that is no identifier.
    pub fn generate_shared_library_deployment(
        &self,
        library_name: &str,
    ) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "Shared libraries")?;
        checked_name("library name", library_name)?;
        let source = format!(
            "{SOLIDITY_HEAD}import {{Math}} from \"@openzeppelin/contracts/utils/math/Math.sol\";\n\n{}",
            include_str!("library.sol").replace("__NAME__", library_name)
        );
        let mut library = contract(library_name.to_string(), source, self.platform, None);
        library.deployment_script = Some(include_str!("link.js").replace("__NAME__", library_name));
        Ok(library)
    }
}
