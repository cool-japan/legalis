//! `applyEffect` in Solidity, for the plain contract, its batch form and the
//! rollup variants.

use legalis_core::Statute;

use super::effects::{Coin, Outcome, Payment, description, outcome};
use crate::functions::ChainResult;

/// The Solidity of one effect.
pub(super) struct SolidityEffect {
    statute_effect: String,
    kind: String,
    outcome: Outcome,
}

impl SolidityEffect {
    /// # Errors
    ///
    /// As [`outcome`].
    pub(super) fn new(statute: &Statute, coin: Option<Coin>) -> ChainResult<Self> {
        Ok(Self {
            statute_effect: description(statute),
            kind: format!("{:?}", statute.effect.effect_type),
            outcome: outcome(statute, coin)?,
        })
    }

    /// The amount of a payment in the coin of the chain.
    fn coin_amount(&self) -> Option<u128> {
        match self.outcome {
            Outcome::Paid(Payment::Coin { amount }) => Some(amount),
            _ => None,
        }
    }

    /// ` payable` when the call that applies the effect carries the money.
    pub(super) fn payable(&self) -> &'static str {
        if self.coin_amount().is_some() {
            " payable"
        } else {
            ""
        }
    }

    /// The functions of an interface beside `applyEffect`.
    pub(super) fn interface(&self) -> &'static str {
        match self.outcome {
            Outcome::Granted => "",
            Outcome::Applied { .. } => {
                "\n    /// @notice Whether the effect applies to an entity\n    \
                 function effectApplied(address entity) external view returns (bool);\n"
            }
            Outcome::Paid(Payment::Coin { .. }) => {
                "\n    /// @notice Total paid to an entity, in wei\n    \
                 function paid(address entity) external view returns (uint256);\n"
            }
            Outcome::Paid(Payment::Token { .. }) => {
                "\n    /// @notice Total paid to an entity, in base units of the token\n    \
                 function paid(address entity) external view returns (uint256);\n\n    \
                 /// @notice Set the token of the payments, once\n    \
                 function setPaymentToken(address token) external;\n"
            }
        }
    }

    /// The statements that change the state and move the money.
    fn statements(&self) -> String {
        let cei = "        // State change before external interactions (CEI pattern)\n";
        match self.outcome {
            Outcome::Granted => format!("{cei}        eligible[beneficiary] = true;\n"),
            Outcome::Applied { revokes } => {
                let revoke = if revokes {
                    "        eligible[beneficiary] = false;\n"
                } else {
                    ""
                };
                format!("{cei}{revoke}        effectApplied[beneficiary] = true;\n")
            }
            Outcome::Paid(Payment::Coin { .. }) => {
                "        require(msg.value == PAYMENT, \"Send exactly PAYMENT\");\n        \
                 _pay(beneficiary);\n"
                    .to_string()
            }
            Outcome::Paid(Payment::Token { .. }) => "        _pay(beneficiary);\n".to_string(),
        }
    }

    /// The function `applyEffect`, which `answers` with `true` on some
    /// targets, followed by everything it needs.
    pub(super) fn functions(&self, answers: bool) -> String {
        let (returns, answer) = if answers {
            (" returns (bool)", "        return true;\n")
        } else {
            ("", "")
        };
        format!(
            r#"    /// @dev Only owner can call; the state changes before any external call.
    /// Effect: {effect}
    function applyEffect(address beneficiary) public{payable}{returns} {{
        require(msg.sender == owner, "Only owner can apply effects");
        require(beneficiary != address(0), "Invalid beneficiary");

{statements}        emit EffectApplied(beneficiary, "{kind}");
{answer}    }}
{support}"#,
            effect = self.statute_effect,
            payable = self.payable(),
            statements = self.statements(),
            kind = self.kind,
            support = self.support(),
        )
    }

    fn support(&self) -> String {
        match &self.outcome {
            Outcome::Granted => String::new(),
            Outcome::Applied { .. } => {
                "\n    /// @notice Whether the effect applies to an entity\n    \
                 mapping(address => bool) public effectApplied;\n"
                    .to_string()
            }
            Outcome::Paid(Payment::Coin { amount }) => format!(
                r#"
    /// @notice What one application of the effect pays, in wei; the owner sends it with the call
    uint256 public constant PAYMENT = {amount};

    /// @notice Total paid to each beneficiary, in wei
    mapping(address => uint256) public paid;

    function _pay(address beneficiary) private {{
        paid[beneficiary] += PAYMENT;
        (bool success, ) = payable(beneficiary).call{{value: PAYMENT}}("");
        require(success, "Payment failed");
    }}
"#
            ),
            Outcome::Paid(Payment::Token { units, divisor }) => format!(
                r#"{token}
    function _pay(address beneficiary) private {{
        uint256 amount = paymentAmount();
{transfer}    }}
"#,
                token = token(
                    *units,
                    *divisor,
                    "owner",
                    "The owner has to approve this contract for it"
                ),
                transfer = transfer(
                    "\"transferFrom(address,address,uint256)\", owner, beneficiary, amount",
                    "        paid[beneficiary] += amount;
",
                ),
            ),
        }
    }

    /// The effect in a contract that applies it when a proof was accepted:
    /// the statements for `beneficiary`, and what they need. Nobody sends
    /// money with a proof, so a payment comes out of what the contract holds;
    /// `holder` can take that back.
    pub(super) fn on_proof(&self, holder: &str) -> (String, String) {
        let kind = &self.kind;
        let event = format!("        emit EffectApplied(beneficiary, \"{kind}\");\n");
        let declared = format!(
            "\n    /// @notice {}\n    event EffectApplied(address indexed beneficiary, string effectType);\n",
            self.statute_effect
        );
        let (statement, support) = match &self.outcome {
            Outcome::Granted => (
                "        entitled[beneficiary] = true;\n",
                "    /// @notice Who was shown to have the right\n    \
                 mapping(address => bool) public entitled;\n"
                    .to_string(),
            ),
            Outcome::Applied { .. } => (
                "        effectApplied[beneficiary] = true;\n",
                "    /// @notice Whether the effect applies to somebody\n    \
                 mapping(address => bool) public effectApplied;\n"
                    .to_string(),
            ),
            Outcome::Paid(Payment::Coin { amount }) => (
                "        _pay(beneficiary);\n",
                format!(
                    r#"    /// @notice What one execution pays, in wei, out of the balance of this contract
    uint256 public constant PAYMENT = {amount};

    /// @notice Total paid to each beneficiary, in wei
    mapping(address => uint256) public paid;

    /// @notice Money for the payments
    receive() external payable {{}}

    function withdraw(uint256 amount) external {{
        require(msg.sender == {holder}, "Not authorized");
        (bool success, ) = payable({holder}).call{{value: amount}}("");
        require(success, "Withdrawal failed");
    }}

    function _pay(address beneficiary) private {{
        require(beneficiary != address(0), "Invalid beneficiary");
        require(address(this).balance >= PAYMENT, "Contract not funded");
        paid[beneficiary] += PAYMENT;
        (bool success, ) = payable(beneficiary).call{{value: PAYMENT}}("");
        require(success, "Payment failed");
    }}
"#
                ),
            ),
            Outcome::Paid(Payment::Token { units, divisor }) => (
                "        _pay(beneficiary);\n",
                format!(
                    r#"{token}
    function withdraw(uint256 amount) external {{
        require(msg.sender == {holder}, "Not authorized");
        _send({holder}, amount);
    }}

    function _pay(address beneficiary) private {{
        require(beneficiary != address(0), "Invalid beneficiary");
        uint256 amount = paymentAmount();
        paid[beneficiary] += amount;
        _send(beneficiary, amount);
    }}

    function _send(address beneficiary, uint256 amount) private {{
{transfer}    }}
"#,
                    token = token(
                        *units,
                        *divisor,
                        holder,
                        "Paid out of the tokens of this contract"
                    ),
                    transfer = transfer("\"transfer(address,uint256)\", beneficiary, amount", ""),
                ),
            ),
        };
        (
            format!("{statement}{event}"),
            format!("{support}{declared}"),
        )
    }

    /// The function `batchApplyEffects`.
    pub(super) fn batch(&self, max: usize) -> String {
        let head = format!(
            r#"
    /// @notice Batch apply effects for gas optimization
    /// @param beneficiaries Array of beneficiary addresses
    function batchApplyEffects(address[] memory beneficiaries) public{} {{
        require(beneficiaries.length <= {max}, "Batch too large");
        require(msg.sender == owner, "Only owner");
"#,
            self.payable()
        );
        if self.coin_amount().is_some() {
            // `applyEffect` would count the same `msg.value` for every entry.
            format!(
                r#"{head}        require(msg.value == PAYMENT * beneficiaries.length, "Send PAYMENT for each");
        for (uint256 i = 0; i < beneficiaries.length; i++) {{
            require(beneficiaries[i] != address(0), "Invalid beneficiary");
            _pay(beneficiaries[i]);
            emit EffectApplied(beneficiaries[i], "{}");
        }}
    }}
"#,
                self.kind
            )
        } else {
            format!(
                r#"{head}        for (uint256 i = 0; i < beneficiaries.length; i++) {{
            applyEffect(beneficiaries[i]);
        }}
    }}
"#
            )
        }
    }
}

/// The token of the payments, which `holder` names once, and the amount.
fn token(units: u128, divisor: u128, holder: &str, note: &str) -> String {
    format!(
        r#"
    /// @notice The ERC-20 token the {holder} chose for the currency of the statute
    address public paymentToken;

    /// @notice Total paid to each beneficiary, in base units of the token
    mapping(address => uint256) public paid;

    /// @notice Set the token of the payments, once
    /// @dev The {holder} answers for the token being worth the currency of the statute
    function setPaymentToken(address token) public {{
        require(msg.sender == {holder}, "Only {holder} can set the token");
        require(paymentToken == address(0), "Token already set");
        require(token.code.length > 0, "Not a token");
        paymentToken = token;
    }}

    /// @notice What one application of the effect pays, in base units of the token
    /// @dev {note}
    function paymentAmount() public view returns (uint256) {{
        uint256 units = {units} * 10 ** _ask(abi.encodeWithSignature("decimals()"));
        require(units % {divisor} == 0, "Token has too few decimals");
        return units / {divisor};
    }}

    function _ask(bytes memory question) private view returns (uint256) {{
        require(paymentToken != address(0), "Payment token not set");
        (bool success, bytes memory answer) = paymentToken.staticcall(question);
        require(success && answer.length >= 32, "Not a token");
        return abi.decode(answer, (uint256));
    }}
"#
    )
}

/// The statements that send `amount` of the token to `beneficiary` with
/// `call`, and check that it has arrived. `record` runs before the call.
fn transfer(call: &str, record: &str) -> String {
    format!(
        r#"        bytes memory balanceOf = abi.encodeWithSignature("balanceOf(address)", beneficiary);
        uint256 balance = _ask(balanceOf);
{record}        (bool success, bytes memory answer) = paymentToken.call(
            abi.encodeWithSignature({call})
        );
        // Some tokens return nothing, others false instead of reverting.
        require(success && (answer.length == 0 || abi.decode(answer, (bool))), "Payment failed");
        require(_ask(balanceOf) == balance + amount, "Payment not received in full");
"#
    )
}
