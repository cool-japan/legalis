//! The playbook for an incident with a contract, from its functions.

use legalis_core::clock::{Clock, SystemClock};

use super::facts::{Access, Entry, Facts, names};
use crate::contract_graph::ContractGraph;
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::generate::vulnerability_report::plain;
use crate::types::IncidentResponseConfig;
use crate::types_19::GeneratedContract;

/// The functions whose name says what they are for.
struct Levers<'a> {
    stop: Vec<&'a Entry>,
    resume: Vec<&'a Entry>,
    rescue: Vec<&'a Entry>,
    replace: Vec<&'a Entry>,
}

impl<'a> Levers<'a> {
    fn of(facts: &'a Facts) -> Self {
        // The part after the owner, of `Owner.function`.
        let called = |words: &'static [&'static str]| {
            facts.functions(move |e| {
                let name = e.name.rsplit('.').next().unwrap_or(&e.name);
                let name = name.to_ascii_lowercase();
                words.iter().any(|word| name.starts_with(word))
            })
        };
        Self {
            stop: called(&["pause", "freeze", "shutdown", "halt", "emergencystop"]),
            resume: called(&["unpause", "unfreeze", "resume"]),
            rescue: called(&[
                "emergencywithdraw",
                "rescue",
                "sweep",
                "recover",
                "withdraw",
            ]),
            replace: called(&["upgradeto", "setimplementation", "upgrade"]),
        }
    }
}

/// One step per function, or what follows from there being none.
fn steps(functions: &[&Entry], none: &str) -> String {
    if functions.is_empty() {
        return format!("- {none}\n");
    }
    functions
        .iter()
        .map(|e| {
            format!(
                "- [ ] `{}` (line {}); {}\n",
                crate::ident::comment(&e.declaration).replace('`', "'"),
                e.line,
                match &e.access {
                    Access::Anyone => "**anyone** can call it, an attacker too".to_string(),
                    access => access.words(),
                }
            )
        })
        .collect()
}

fn detection(facts: &Facts) -> String {
    let writes_role = |e: &Entry| facts.writes_role(e);
    let mut events: Vec<String> = facts
        .graph
        .nodes
        .iter()
        .filter_map(|node| node.function.as_ref())
        .flat_map(|function| function.emits.iter().map(|name| plain(name)))
        .collect();
    events.sort();
    events.dedup();
    format!(
        "## Detection\n\nTo watch:\n\n\
         - [ ] Events of the contract: {}\n\
         - [ ] Calls that leave no event, so watch the transactions: {}\n\
         - [ ] Calls that change who has a role: {}\n\
         - [ ] Calls that run the code of others: {}\n\
         - [ ] The balance of the contract, which these can raise: {}\n\n\
         - [ ] Decide which numbers are unusual for this contract, and who is told.\n\n",
        if events.is_empty() {
            "none".to_string()
        } else {
            events.join(", ")
        },
        names(&facts.functions(|e| !e.emits && (!e.writes.is_empty() || !e.calls_out.is_empty()))),
        names(&facts.functions(writes_role)),
        names(&facts.functions(|e| !e.calls_out.is_empty())),
        names(&facts.functions(|e| e.payable)),
    )
}

fn containment(facts: &Facts, levers: &Levers) -> String {
    format!(
        "## Containment\n\nStop the contract:\n\n{}\n\
         Bring ether and tokens to safety:\n\n{}\n\
         Close the way in:\n\n\
         - [ ] These stay open to anyone until the contract is stopped: {}\n\
         - [ ] Change the keys of the roles if one may be known: {}\n\n\
         Tell those concerned:\n\n\
         - [ ] The people listed above\n\
         - [ ] The users, without the details of a fault that is still open\n\n",
        steps(
            &levers.stop,
            "The source has no function whose name says that it stops the contract. Decide \
             beforehand what to\n  do instead."
        ),
        steps(
            &levers.rescue,
            "The source has no function whose name says that it withdraws or rescues funds."
        ),
        names(&facts.functions(|e| e.access == Access::Anyone)),
        facts.titles(&facts.roles),
    )
}

fn recovery(levers: &Levers) -> String {
    format!(
        "## Recovery\n\n\
         - [ ] Find the cause, and write a test that shows it\n\
         - [ ] Repair the source, and have others review it\n\n\
         Put the repaired contract in place:\n\n{}\n\
         Open the contract again:\n\n{}\n\
         - [ ] Compare the state with that before the incident, and settle what users lost\n\n",
        steps(
            &levers.replace,
            "The source has no function whose name says that it replaces the code: deploy a new \
             contract, and move\n  the state and the users to it."
        ),
        steps(
            &levers.resume,
            "The source has no function whose name says that it opens the contract again."
        ),
    )
}

const POST_MORTEM: &str = "## Post-Mortem\n\nTo fill in afterwards:\n\n\
    | Question | Answer |\n|----------|--------|\n\
    | First sign, with its time and block | |\n\
    | Who noticed it, and how | |\n\
    | First and last transaction of the incident | |\n\
    | When the contract was stopped | |\n\
    | Functions and variables concerned | |\n\
    | Cause | |\n\
    | Users and amounts concerned | |\n\
    | What worked, what did not | |\n\
    | What changes, who does it, and by when | |\n\n";

impl ContractGenerator {
    /// The playbook of [`Self::generate_incident_response_playbook_at`], with
    /// the date of the system.
    ///
    /// # Errors
    ///
    /// As that method.
    pub fn generate_incident_response_playbook(
        &self,
        contract: &GeneratedContract,
        config: &IncidentResponseConfig,
    ) -> ChainResult<String> {
        self.generate_incident_response_playbook_at(contract, config, &SystemClock)
    }

    /// Writes what to do when something goes wrong with a Solidity contract:
    /// what to watch, which functions of this contract stop it, move its
    /// funds or replace it, and who can call them.
    ///
    /// These functions are recognised by their names; the playbook says so
    /// when there is none. Times to react and the people who do so are for
    /// the operator to decide; the contacts come from the configuration.
    ///
    /// # Errors
    ///
    /// As [`ContractGraph::of`].
    pub fn generate_incident_response_playbook_at(
        &self,
        contract: &GeneratedContract,
        config: &IncidentResponseConfig,
        clock: &dyn Clock,
    ) -> ChainResult<String> {
        let facts = Facts::of(ContractGraph::of(contract, &[])?);
        let levers = Levers::of(&facts);
        let mut out = format!(
            "# Incident Response Playbook\n\n**Contract:** {}\n**Platform:** {:?}\n\
             **Date:** {}\n\n{}## Contacts\n\n",
            plain(&contract.name),
            contract.platform,
            clock.today().format("%Y-%m-%d"),
            facts.missing()
        );
        if config.emergency_contacts.is_empty() {
            out.push_str(
                "- [ ] None was given. Name who decides, who holds the keys and who speaks.\n",
            );
        }
        for contact in &config.emergency_contacts {
            out.push_str(&format!("- {}\n", plain(contact)));
        }
        out.push_str(&format!(
            "\n## The Contract\n\n{}\n\
             - [ ] Decide which of these calls would be an emergency, and how fast somebody has \
             to act.\n\n",
            facts.table()
        ));
        if config.include_detection {
            out.push_str(&detection(&facts));
        }
        if config.include_containment {
            out.push_str(&containment(&facts, &levers));
        }
        if config.include_recovery {
            out.push_str(&recovery(&levers));
        }
        if config.include_postmortem {
            out.push_str(POST_MORTEM);
        }
        out.push_str(
            "## Limits\n\nWritten from the source alone; functions are recognised by their names. \
             Try each step on a test\nnetwork before it is needed.\n",
        );
        Ok(out)
    }
}
