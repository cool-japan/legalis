//! A parameter that adapts itself by one of five rules, in Solidity and
//! Vyper. Both languages calculate the same values.

use num_bigint::BigUint;

use crate::contractgenerator_type::ContractGenerator;
use crate::functions::{ChainResult, to_pascal_case};
use crate::generate::{SOLIDITY_HEAD, abi, bounded_text, compose, insert};
use crate::ident::{checked_address, checked_name, quoted};
use crate::types::AdaptiveParameterConfig;
use crate::types_19::{AdaptationStrategy, ChainError, GeneratedContract, TargetPlatform};
use crate::verifiers::solidity::{Attested, Statement};

/// What a strategy looks at.
#[derive(Clone, Copy)]
struct Inputs {
    market: bool,
    usage: bool,
    prediction: bool,
    decision: bool,
}

impl Inputs {
    fn of(strategy: &AdaptationStrategy) -> Self {
        let hybrid = *strategy == AdaptationStrategy::Hybrid;
        Self {
            market: hybrid || *strategy == AdaptationStrategy::MarketBased,
            usage: hybrid || *strategy == AdaptationStrategy::UsageBased,
            prediction: hybrid || *strategy == AdaptationStrategy::AiDriven,
            decision: *strategy == AdaptationStrategy::GovernanceBased,
        }
    }

    fn rule(self) -> &'static str {
        match self {
            Self {
                market: true,
                usage: true,
                ..
            } => {
                "the mean of what the price, the usage\n__LINE__ and, where there is a new one, the prediction suggest"
            }
            Self { market: true, .. } => "in proportion to a price",
            Self { usage: true, .. } => {
                "by at most an eighth, up when it is used more than the target"
            }
            Self {
                prediction: true, ..
            } => "a quarter of the way to a prediction",
            _ => "to the value that the governor decided",
        }
    }

    /// `(Solidity type, name)` of the constructor's parameters. `signer`
    /// tells whether the configuration leaves the oracle open.
    fn parameters(
        self,
        platform: TargetPlatform,
        signer: bool,
    ) -> Vec<(&'static str, &'static str)> {
        let vyper = platform == TargetPlatform::Vyper;
        let mut all = Vec::new();
        if self.market {
            all.extend([
                ("address", "feed"),
                ("uint256", if vyper { "max_age" } else { "maxAge" }),
            ]);
        }
        if self.usage {
            all.extend([
                ("address", if vyper { "usage_meter" } else { "usageMeter" }),
                ("uint256", "target"),
            ]);
        }
        if self.prediction && signer {
            all.push(("address", if vyper { "oracle" } else { "firstSigner" }));
        }
        if self.decision {
            all.push(("address", if vyper { "decider" } else { "governorAddress" }));
        }
        all
    }
}

/// The initial value and its limits.
struct Limits {
    initial: BigUint,
    minimum: BigUint,
    maximum: BigUint,
}

impl Limits {
    /// All below 2^128, so that no product in the contracts overflows.
    fn of(config: &AdaptiveParameterConfig) -> ChainResult<Self> {
        let largest = (BigUint::from(1_u8) << 128_u32) - 1_u8;
        let number = |what: &str, text: &str| {
            let digits =
                !text.is_empty() && text.len() <= 39 && text.bytes().all(|b| b.is_ascii_digit());
            BigUint::parse_bytes(text.as_bytes(), 10)
                .filter(|value| digits && *value <= largest)
                .ok_or_else(|| {
                    ChainError::GenerationError(format!(
                        "the {what} '{}' is not a whole number below 2^128",
                        crate::ident::comment(text)
                    ))
                })
        };
        let limits = Self {
            initial: number("initial value", &config.initial_value)?,
            minimum: match &config.min_value {
                Some(text) => number("minimum value", text)?,
                None => BigUint::default(),
            },
            maximum: match &config.max_value {
                Some(text) => number("maximum value", text)?,
                None => largest.clone(),
            },
        };
        if limits.minimum > limits.initial || limits.initial > limits.maximum {
            return Err(ChainError::GenerationError(format!(
                "the initial value {} is not between {} and {}",
                limits.initial, limits.minimum, limits.maximum
            )));
        }
        Ok(limits)
    }
}

const SOLIDITY_MARKET: &str = r#"
    /// @notice The price when the contract was deployed; it stands for the initial value
    uint256 public immutable referencePrice;
"#;
const SOLIDITY_USAGE: &str = r#"
    /// @notice Who reports the usage
    address public immutable meter;
    /// @notice Usage in UPDATE_FREQUENCY blocks at which the value stays as it is
    uint256 public immutable targetUsage;
    /// @notice Usage since the last adaptation
    uint256 public usage;
"#;
const SOLIDITY_USAGE_FUNCTION: &str = r#"
    /// @notice Report usage
    function recordUsage(uint256 units) external {
        require(msg.sender == meter, "Not authorized");
        usage += units;
    }

    /// @dev The rule for the base fee in EIP-1559: the value changes by an eighth of its relative
    /// distance to the target, and usage above twice the target counts as twice the target
    function _usageValue() private view returns (uint256) {
        uint256 blocks = block.number - lastUpdateBlock;
        if (blocks < UPDATE_FREQUENCY) blocks = UPDATE_FREQUENCY;
        uint256 target = targetUsage * blocks / UPDATE_FREQUENCY;
        uint256 used = usage < 2 * target ? usage : 2 * target;
        if (used > target) {
            uint256 up = currentValue * (used - target) / target / 8;
            return currentValue + (up > 0 ? up : 1);
        }
        return currentValue - currentValue * (target - used) / target / 8;
    }
"#;

const SOLIDITY_PREDICTION_FUNCTION: &str = r#"
    /// @notice Hand in a signed prediction of the best value; the next adaptation uses it
    function submitPrediction(uint256 value, uint256 deadline, bytes calldata signature) external {
        require(value >= MIN_VALUE && value <= MAX_VALUE, "Out of range");
__REQUIRE__
        prediction = value;
        predictionPending = true;
        emit PredictionSubmitted(value);
    }

    /// @dev Exponential smoothing with the factor 1/4: a quarter of the way, at least 1
    function _predictedValue() private view returns (uint256) {
        if (prediction > currentValue) return currentValue + (prediction - currentValue + 3) / 4;
        return currentValue - (currentValue - prediction + 3) / 4;
    }
"#;

const SOLIDITY_DECISION: &str = r#"
    /// @notice Decides about the value: the contract in which votes are counted, or its timelock
    address public immutable governor;
    uint256 public decidedValue = INITIAL_VALUE;

    event ValueDecided(uint256 value);
"#;
const SOLIDITY_DECISION_FUNCTION: &str = r#"
    /// @notice Decide about the value; the next adaptation takes it over
    function decideValue(uint256 value) external {
        require(msg.sender == governor, "Not authorized");
        require(value >= MIN_VALUE && value <= MAX_VALUE, "Out of range");
        decidedValue = value;
        emit ValueDecided(value);
    }
"#;

const VYPER_INTERFACE: &str = r#"
# A Chainlink price feed
interface PriceFeed:
    def decimals() -> uint8: view
    def latestRoundData() -> (uint80, int256, uint256, uint256, uint80): view
"#;
const VYPER_MARKET: &str = r#"
price_feed: public(immutable(address))
# Age in seconds from which a price is refused
max_price_age: public(immutable(uint256))
# The price when the contract was deployed; it stands for the initial value
reference_price: public(uint256)
"#;
const VYPER_MARKET_FUNCTION: &str = r#"
@internal
@view
def _latest_price(feed: address, max_age: uint256) -> uint256:
    """The price with the decimals of the feed; the contract trusts the feed"""
    round_id: uint80 = 0
    answer: int256 = 0
    started_at: uint256 = 0
    updated_at: uint256 = 0
    answered_in: uint80 = 0
    (round_id, answer, started_at, updated_at, answered_in) = PriceFeed(feed).latestRoundData()
    assert answer > 0 and answer <= convert(max_value(uint96), int256), "Invalid price"
    assert updated_at <= block.timestamp and block.timestamp - updated_at <= max_age, "Stale price"
    return convert(answer, uint256)

@internal
@view
def _market_value() -> uint256:
    """initial value * price / reference price"""
    return INITIAL_VALUE * self._latest_price(price_feed, max_price_age) / self.reference_price
"#;

const VYPER_USAGE: &str = r#"
# Who reports the usage
meter: public(immutable(address))
# Usage in UPDATE_FREQUENCY blocks at which the value stays as it is
target_usage: public(immutable(uint256))
# Usage since the last adaptation
usage: public(uint256)
"#;
const VYPER_USAGE_FUNCTION: &str = r#"
@external
def record_usage(units: uint256):
    """Report usage"""
    assert msg.sender == meter, "Not authorized"
    self.usage += units

@internal
@view
def _usage_value() -> uint256:
    """
    The rule for the base fee in EIP-1559: the value changes by an eighth of its relative
    distance to the target, and usage above twice the target counts as twice the target
    """
    blocks: uint256 = max(block.number - self.last_update_block, UPDATE_FREQUENCY)
    target: uint256 = target_usage * blocks / UPDATE_FREQUENCY
    used: uint256 = min(self.usage, 2 * target)
    if used > target:
        return self.current_value + max(self.current_value * (used - target) / target / 8, 1)
    return self.current_value - self.current_value * (target - used) / target / 8
"#;

const VYPER_PREDICTION: &str = r#"
model_id: public(String[64])
# Sends the predictions of the model, which runs off-chain
model_oracle: public(immutable(address))
prediction: public(uint256)
prediction_pending: public(bool)

event PredictionSubmitted:
    predicted: uint256
"#;
const VYPER_PREDICTION_FUNCTION: &str = r#"
@external
def submit_prediction(predicted: uint256):
    """Hand in a prediction of the best value; the next adaptation uses it"""
    assert msg.sender == model_oracle, "Not authorized"
    assert predicted >= MIN_VALUE and predicted <= MAX_VALUE, "Out of range"
    self.prediction = predicted
    self.prediction_pending = True
    log PredictionSubmitted(predicted)

@internal
@view
def _predicted_value() -> uint256:
    """Exponential smoothing with the factor 1/4: a quarter of the way, at least 1"""
    if self.prediction > self.current_value:
        return self.current_value + (self.prediction - self.current_value + 3) / 4
    return self.current_value - (self.current_value - self.prediction + 3) / 4
"#;

const VYPER_DECISION: &str = r#"
# Decides about the value: the contract in which votes are counted, or its timelock
governor: public(immutable(address))
decided_value: public(uint256)

event ValueDecided:
    decision: uint256
"#;
const VYPER_DECISION_FUNCTION: &str = r#"
@external
def decide_value(decision: uint256):
    """Decide about the value; the next adaptation takes it over"""
    assert msg.sender == governor, "Not authorized"
    assert decision >= MIN_VALUE and decision <= MAX_VALUE, "Out of range"
    self.decided_value = decision
    log ValueDecided(decision)
"#;

impl ContractGenerator {
    /// Generates a contract that adapts one of its parameters, in Solidity or
    /// Vyper. Anyone can trigger an adaptation when `update_frequency` blocks
    /// have passed since the last one; the result stays within `min_value`
    /// and `max_value` (without them, 0 and 2^128 - 1).
    ///
    /// * [`AdaptationStrategy::MarketBased`]: `initial_value * price /
    ///   price at deployment`, with a Chainlink price feed.
    /// * [`AdaptationStrategy::UsageBased`]: the rule for the base fee of
    ///   EIP-1559 with the usage that the account named in the constructor
    ///   reports: at most an eighth up or down.
    /// * [`AdaptationStrategy::AiDriven`]: a quarter of the way to the latest
    ///   prediction of the oracle (`model_config.oracle_address`, or the
    ///   constructor's argument), which signs it (Solidity) or sends it
    ///   (Vyper). The model runs off-chain; without a new prediction there is
    ///   no adaptation.
    /// * [`AdaptationStrategy::GovernanceBased`]: the value that the governor
    ///   named in the constructor decided. Votes are counted there, not here.
    /// * [`AdaptationStrategy::Hybrid`]: the mean of what the first two and,
    ///   if there is a new one, the prediction suggest.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for a value that is not a whole number
    /// below 2^128, an initial value outside the limits, an update frequency
    /// of 0, an invalid oracle address and, in Vyper, names longer than 64
    /// bytes; an error that [`ChainError::is_unsupported`] recognises for
    /// other platforms.
    pub fn generate_adaptive_contract(
        &self,
        config: &AdaptiveParameterConfig,
    ) -> ChainResult<GeneratedContract> {
        let name = format!("Adaptive{}", to_pascal_case(&config.parameter_name));
        let source = match self.platform {
            TargetPlatform::Solidity => self.generate_solidity_adaptive(config, &name)?,
            TargetPlatform::Vyper => self.generate_vyper_adaptive(config, &name)?,
            other => return Err(ChainError::no_template("Adaptive contracts", other)),
        };
        abi::described(name, source, self.platform)
    }

    /// The Solidity source of [`Self::generate_adaptive_contract`].
    ///
    /// # Errors
    ///
    /// As there, and for a name that is no identifier.
    pub fn generate_solidity_adaptive(
        &self,
        config: &AdaptiveParameterConfig,
        contract_name: &str,
    ) -> ChainResult<String> {
        checked_name("contract name", contract_name)?;
        let inputs = Inputs::of(&config.strategy);
        let signer = oracle(config);
        let mut prefix = String::new();
        let mut bases = Vec::new();
        let mut initializers = String::new();
        let mut state = String::new();
        let mut setup = String::new();
        let mut reset = String::new();
        let mut functions = String::new();
        if inputs.market {
            prefix.push_str(include_str!("../defi/price_feed.sol"));
            bases.push("PriceFeedReader");
            initializers.push_str("\n        PriceFeedReader(feed, maxAge)");
            state.push_str(SOLIDITY_MARKET);
            setup.push_str("        referencePrice = latestPrice();\n");
        }
        if inputs.usage {
            state.push_str(SOLIDITY_USAGE);
            setup.push_str(
                "        require(usageMeter != address(0), \"Meter required\");\n        \
                 require(target > 0 && target <= type(uint64).max, \"Invalid target\");\n        \
                 meter = usageMeter;\n        targetUsage = target;\n",
            );
            reset.push_str("        usage = 0;\n");
            functions.push_str(SOLIDITY_USAGE_FUNCTION);
        }
        if inputs.prediction {
            let attested = Attested::new(contract_name, signer)?;
            let statement = Statement::new(
                "Prediction",
                0,
                &[
                    ("string", "modelId", "modelId"),
                    ("uint256", "value", "value"),
                ],
            );
            prefix.push_str(attested.base);
            prefix.push('\n');
            bases.push("AttestedStatements");
            initializers.push_str("\n        ");
            initializers.push_str(&attested.initializer);
            state.push_str(&format!(
                "\n    /// @notice The model, which runs off-chain; a registered signer signs its predictions\n    \
                 string public modelId = \"__MODEL__\";\n    uint256 public prediction;\n    \
                 bool public predictionPending;\n\n{}\n    \
                 event PredictionSubmitted(uint256 value);\n",
                statement.declaration()
            ));
            reset.push_str("        predictionPending = false;\n");
            functions.push_str(&compose(
                SOLIDITY_PREDICTION_FUNCTION,
                &[("__REQUIRE__", &statement.require())],
            ));
        }
        if inputs.decision {
            state.push_str(SOLIDITY_DECISION);
            setup.push_str(
                "        require(governorAddress != address(0), \"Governor required\");\n        \
                 governor = governorAddress;\n",
            );
            functions.push_str(SOLIDITY_DECISION_FUNCTION);
        }
        let calculation = match config.strategy {
            AdaptationStrategy::MarketBased => {
                "        value = INITIAL_VALUE * latestPrice() / referencePrice;\n"
            }
            AdaptationStrategy::UsageBased => "        value = _usageValue();\n",
            AdaptationStrategy::AiDriven => {
                "        require(predictionPending, \"No new prediction\");\n        value = _predictedValue();\n"
            }
            AdaptationStrategy::GovernanceBased => "        value = decidedValue;\n",
            AdaptationStrategy::Hybrid => {
                "        value = INITIAL_VALUE * latestPrice() / referencePrice + _usageValue();\n        \
                 value = predictionPending ? (value + _predictedValue()) / 3 : value / 2;\n"
            }
        };
        initializers.push_str(if bases.is_empty() { "" } else { "\n    " });
        let bases = if bases.is_empty() {
            String::new()
        } else {
            format!("is {} ", bases.join(", "))
        };
        let list: Vec<String> = inputs
            .parameters(TargetPlatform::Solidity, signer.is_none())
            .iter()
            .map(|(kind, name)| format!("{kind} {name}"))
            .collect();
        let text = compose(
            &format!("{SOLIDITY_HEAD}{prefix}{}", include_str!("adaptive.sol")),
            &[
                ("__RULE__", inputs.rule()),
                ("__LINE__", "///"),
                ("__BASES__", &bases),
                ("__STATE__", &state),
                ("__PARAMETERS__", &list.join(", ")),
                ("__INITIALIZERS__", &initializers),
                ("__SETUP__", &setup),
                ("__RESET__", &reset),
                ("__CALCULATION__", calculation),
                ("__FUNCTIONS__", &functions),
            ],
        );
        adaptive_text(
            &text,
            config,
            contract_name,
            &quoted(&config.parameter_name),
            &quoted(model_id(config)),
        )
    }

    /// The Vyper source of [`Self::generate_adaptive_contract`].
    ///
    /// # Errors
    ///
    /// As there, and for a name that is no identifier.
    pub fn generate_vyper_adaptive(
        &self,
        config: &AdaptiveParameterConfig,
        contract_name: &str,
    ) -> ChainResult<String> {
        checked_name("contract name", contract_name)?;
        let inputs = Inputs::of(&config.strategy);
        let mut state = String::new();
        let mut setup = String::new();
        let mut reset = String::new();
        let mut functions = String::new();
        if inputs.market {
            state.push_str(VYPER_MARKET);
            setup.push_str(
                "    assert feed.is_contract, \"Price feed required\"\n    \
                 assert max_age > 0, \"Invalid price age\"\n    \
                 price_feed = feed\n    max_price_age = max_age\n    \
                 self.reference_price = self._latest_price(feed, max_age)\n",
            );
            functions.push_str(VYPER_MARKET_FUNCTION);
        }
        if inputs.usage {
            state.push_str(VYPER_USAGE);
            setup.push_str(
                "    assert usage_meter != empty(address), \"Meter required\"\n    \
                 assert target > 0 and target <= convert(max_value(uint64), uint256), \"Invalid target\"\n    \
                 meter = usage_meter\n    target_usage = target\n",
            );
            reset.push_str("    self.usage = 0\n");
            functions.push_str(VYPER_USAGE_FUNCTION);
        }
        if inputs.prediction {
            let first = match oracle(config) {
                Some(address) => checked_address("oracle address", address)?,
                None => "oracle".to_string(),
            };
            state.push_str(VYPER_PREDICTION);
            setup.push_str(&format!(
                "    first_oracle: address = {first}\n    \
                 assert first_oracle != empty(address), \"Oracle required\"\n    \
                 model_oracle = first_oracle\n    self.model_id = \"__MODEL__\"\n"
            ));
            reset.push_str("    self.prediction_pending = False\n");
            functions.push_str(VYPER_PREDICTION_FUNCTION);
        }
        if inputs.decision {
            state.push_str(VYPER_DECISION);
            setup.push_str(
                "    assert decider != empty(address), \"Governor required\"\n    \
                 governor = decider\n    self.decided_value = INITIAL_VALUE\n",
            );
            functions.push_str(VYPER_DECISION_FUNCTION);
        }
        let calculation = match config.strategy {
            AdaptationStrategy::MarketBased => "    value = self._market_value()\n",
            AdaptationStrategy::UsageBased => "    value = self._usage_value()\n",
            AdaptationStrategy::AiDriven => {
                "    assert self.prediction_pending, \"No new prediction\"\n    value = self._predicted_value()\n"
            }
            AdaptationStrategy::GovernanceBased => "    value = self.decided_value\n",
            AdaptationStrategy::Hybrid => {
                "    value = self._market_value() + self._usage_value()\n    \
                 if self.prediction_pending:\n        \
                 value = (value + self._predicted_value()) / 3\n    else:\n        \
                 value = value / 2\n"
            }
        };
        let list: Vec<String> = inputs
            .parameters(TargetPlatform::Vyper, oracle(config).is_none())
            .iter()
            .map(|(kind, name)| format!("{name}: {kind}"))
            .collect();
        let text = compose(
            include_str!("adaptive.vy"),
            &[
                ("__RULE__", inputs.rule()),
                ("__LINE__", "#"),
                (
                    "__INTERFACE__",
                    if inputs.market { VYPER_INTERFACE } else { "" },
                ),
                ("__STATE__", &state),
                ("__PARAMETERS__", &list.join(", ")),
                ("__SETUP__", &setup),
                ("__RESET__", &reset),
                ("__CALCULATION__", calculation),
                ("__FUNCTIONS__", &functions),
            ],
        );
        adaptive_text(
            &text,
            config,
            contract_name,
            &bounded_text("the parameter name", &config.parameter_name, 64)?,
            &bounded_text("the model id", model_id(config), 64)?,
        )
    }
}

fn oracle(config: &AdaptiveParameterConfig) -> Option<&str> {
    config.model_config.as_ref()?.oracle_address.as_deref()
}

fn model_id(config: &AdaptiveParameterConfig) -> &str {
    config
        .model_config
        .as_ref()
        .map_or("", |model| model.model_id.as_str())
}

fn adaptive_text(
    text: &str,
    config: &AdaptiveParameterConfig,
    contract_name: &str,
    parameter: &str,
    model: &str,
) -> ChainResult<String> {
    let limits = Limits::of(config)?;
    if config.update_frequency == 0 {
        return Err(ChainError::GenerationError(
            "an update frequency of 0 blocks".to_string(),
        ));
    }
    Ok(insert(
        text,
        &[
            ("__INITIAL__", &limits.initial.to_string()),
            ("__MINIMUM__", &limits.minimum.to_string()),
            ("__MAXIMUM__", &limits.maximum.to_string()),
            ("__FREQUENCY__", &config.update_frequency.to_string()),
            ("__PARAMETER__", parameter),
            ("__MODEL__", model),
            ("__NAME__", contract_name),
        ],
    ))
}
