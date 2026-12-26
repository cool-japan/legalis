//! A drawing of the functions and variables of a contract.

use crate::contract_graph::{ContractGraph, NodeKind};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::generate::source_reports::heading;
use crate::types::ContractVisualizationConfig;
use crate::types_19::{ChainError, GeneratedContract};

impl ContractGenerator {
    /// Draws the functions and state variables of a Solidity contract, and
    /// what calls, reads and writes what, as a Markdown document with a
    /// diagram in the language of mermaid and the same graph as JSON.
    ///
    /// * `enable_3d`, `ar_enabled`, `vr_enabled`: also as a model in glTF
    ///   2.0, one metre large for a table in augmented reality, three metres
    ///   otherwise. This crate shows nothing itself: open the model in a
    ///   viewer.
    /// * `interactive`: also a part per function and variable that a reader of
    ///   Markdown opens with a click.
    ///
    /// [`ContractGraph`] gives the parts one by one, takes the sources of
    /// bases and libraries, and names its limits.
    ///
    /// # Errors
    ///
    /// As [`ContractGraph::of`].
    pub fn generate_contract_visualization(
        &self,
        contract: &GeneratedContract,
        config: &ContractVisualizationConfig,
    ) -> ChainResult<String> {
        let graph = ContractGraph::of(contract, &[])?;
        let json = |value: &serde_json::Value, pretty: bool| {
            let text = if pretty {
                serde_json::to_string_pretty(value)
            } else {
                serde_json::to_string(value)
            };
            text.map_err(|e| ChainError::GenerationError(e.to_string()))
        };
        let mut out = heading("Contract Visualization", contract);
        out.push_str("| Kind | Number |\n|------|--------|\n");
        for kind in NodeKind::ALL {
            let count = graph.of_kind(kind).count();
            out.push_str(&format!("| {} | {count} |\n", kind.label()));
        }
        out.push_str(&format!(
            "\n## Diagram\n\nThin arrows are calls, dashed ones reads and thick ones writes.\n\n\
             ```mermaid\n{}```\n\n",
            graph.mermaid()
        ));
        if !graph.missing.is_empty() {
            out.push_str(&format!(
                "Not in the diagram, because their source was not supplied: {}.\n\n",
                graph.missing.join(", ")
            ));
        }
        if config.interactive {
            out.push_str(&format!(
                "## Functions and Variables\n\n{}",
                graph.details()
            ));
        }
        out.push_str(&format!(
            "## Data\n\n```json\n{}\n```\n",
            json(&graph.json(), true)?
        ));
        if config.enable_3d || config.ar_enabled || config.vr_enabled {
            let metres = if config.ar_enabled { 1.0 } else { 3.0 };
            out.push_str(&format!(
                "\n## Model\n\nA model in glTF 2.0; save it as a file that ends in `.gltf`. Its \
                 longest side\nmeasures {metres} m. Functions that can be called from outside are \
                 at the top, variables\nand calls of other contracts at the bottom. Each cube has \
                 the name of what it stands for.\n\n```json\n{}\n```\n",
                json(&graph.gltf(metres), false)?
            ));
        }
        Ok(out)
    }
}
