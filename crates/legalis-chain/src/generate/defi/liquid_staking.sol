/// @dev The deposit contract of Ethereum's consensus layer
interface IDepositContract {
    function deposit(
        bytes calldata pubkey,
        bytes calldata withdrawal_credentials,
        bytes calldata signature,
        bytes32 deposit_data_root
    ) external payable;
}

/// @dev Receives what the consensus layer pays out. The payments arrive without a call, so they
/// wait here until a report has counted them.
contract __NAME__WithdrawalVault {
    address public immutable pool;

    constructor() {
        pool = msg.sender;
    }

    receive() external payable {}

    function collect(uint256 amount) external {
        require(msg.sender == pool, "Not authorized");
        (bool success, ) = pool.call{value: amount}("");
        require(success, "Transfer failed");
    }
}

/// @title __NAME__ Liquid Staking
/// @notice Stake ETH and receive a token whose value in ETH follows the validators' balances
/// @dev Trusts the reporter for the validators' balances, within the limits of a report, and the
/// operator to deposit for keys that nobody has deposited for before: the consensus layer keeps
/// the withdrawal credentials of a key's first deposit. A withdrawal is fixed in ETH when it is
/// requested; later losses fall on those who stay.
contract __NAME__LiquidStaking is ERC20, Ownable2Step, ReentrancyGuard {
    struct Withdrawal {
        address owner;
        uint256 amount;
        /// Everything requested up to and including this withdrawal
        uint256 cumulative;
    }

    uint256 public constant VALIDATOR_DEPOSIT = 32 ether;
    uint256 public constant REPORT_INTERVAL = 20 hours;
    uint256 private constant VIRTUAL = 1000;

    IDepositContract public immutable depositContract;
    __NAME__WithdrawalVault public immutable withdrawalVault;

    address public operator;
    address public reporter;

    /// @notice ETH in this contract, whether promised to withdrawals or not
    uint256 public buffer;
    /// @notice Deposits made for validators
    uint256 public validatorsDeposited;
    /// @notice Deposits that the last report has seen on the consensus layer
    uint256 public validatorsReported;
    /// @notice Balance of all validators in the last report
    uint256 public validatorsBalance;
    uint256 public lastReport;
    /// @notice Largest change of all ETH by one report, in basis points. Requested withdrawals
    /// do not lower the base, so that the last ones can still be served
    uint256 public maxIncrease = 100;
    uint256 public maxDecrease = 500;

    Withdrawal[] public withdrawals;
    uint256 public withdrawalsRequested;
    uint256 public withdrawalsPaid;

    event RolesSet(address indexed operator, address indexed reporter);
    event LimitsSet(uint256 maxIncrease, uint256 maxDecrease);
    event Staked(address indexed staker, uint256 amount, uint256 shares);
    event ValidatorDeposited(bytes pubkey);
    event Reported(uint256 validators, uint256 balance, uint256 collected, uint256 total);
    event WithdrawalRequested(uint256 indexed id, address indexed owner, uint256 amount);
    event WithdrawalPaid(uint256 indexed id, address indexed owner, uint256 amount);

    constructor(address depositContractAddress, address firstOperator, address firstReporter)
        ERC20("__NAME__ Staked ETH", "LST")
        Ownable(msg.sender)
    {
        require(depositContractAddress.code.length > 0, "Deposit contract required");
        depositContract = IDepositContract(depositContractAddress);
        withdrawalVault = new __NAME__WithdrawalVault();
        lastReport = block.timestamp;
        _setRoles(firstOperator, firstReporter);
    }

    receive() external payable {
        require(msg.sender == address(withdrawalVault), "Use stake");
    }

    function setRoles(address newOperator, address newReporter) external onlyOwner {
        _setRoles(newOperator, newReporter);
    }

    /// @notice Change the limits of a report, for instance after a large slashing
    function setLimits(uint256 increase, uint256 decrease) external onlyOwner {
        require(increase <= 10000 && decrease <= 10000, "Invalid limits");
        (maxIncrease, maxDecrease) = (increase, decrease);
        emit LimitsSet(increase, decrease);
    }

    /// @notice All ETH here, on the way to validators and with them
    function totalOwned() public view returns (uint256) {
        uint256 underway = (validatorsDeposited - validatorsReported) * VALIDATOR_DEPOSIT;
        return buffer + underway + validatorsBalance;
    }

    /// @notice ETH that belongs to the holders of the token
    function totalPooled() public view returns (uint256) {
        uint256 owned = totalOwned();
        uint256 owed = withdrawalsRequested - withdrawalsPaid;
        return owned > owed ? owned - owed : 0;
    }

    function sharesFor(uint256 amount) public view returns (uint256) {
        return Math.mulDiv(amount, totalSupply() + VIRTUAL, totalPooled() + VIRTUAL);
    }

    function amountFor(uint256 shares) public view returns (uint256) {
        return Math.mulDiv(shares, totalPooled() + VIRTUAL, totalSupply() + VIRTUAL);
    }

    /// @notice ETH per token with 18 decimals
    function exchangeRate() external view returns (uint256) {
        return amountFor(1e18);
    }

    /// @notice Stake and receive derivative tokens at the current exchange rate
    function stake() external payable nonReentrant returns (uint256 shares) {
        shares = sharesFor(msg.value);
        require(shares > 0, "Amount too small");
        buffer += msg.value;
        _mint(msg.sender, shares);
        emit Staked(msg.sender, msg.value, shares);
    }

    /// @notice Stake 32 ETH with a new validator whose balance is paid out to the vault only
    /// @param depositDataRoot checked by the deposit contract against the other values
    function depositToValidator(
        bytes calldata pubkey,
        bytes calldata signature,
        bytes32 depositDataRoot
    ) external nonReentrant {
        require(msg.sender == operator, "Not the operator");
        uint256 owed = withdrawalsRequested - withdrawalsPaid;
        require(buffer >= owed + VALIDATOR_DEPOSIT, "Not enough free ETH");
        buffer -= VALIDATOR_DEPOSIT;
        validatorsDeposited += 1;
        depositContract.deposit{value: 32 ether}(
            pubkey, withdrawalCredentials(), signature, depositDataRoot
        );
        emit ValidatorDeposited(pubkey);
    }

    /// @notice Credentials of the kind 0x01: the vault's address
    function withdrawalCredentials() public view returns (bytes memory) {
        return abi.encodePacked(bytes1(0x01), bytes11(0), address(withdrawalVault));
    }

    /// @notice Record the state of the consensus layer
    /// @param validators deposits seen there so far, exited validators included
    /// @param balance balance of all validators at that moment
    /// @param collected what the vault held at that same moment
    function report(uint256 validators, uint256 balance, uint256 collected) external nonReentrant {
        require(msg.sender == reporter, "Not the reporter");
        require(block.timestamp >= lastReport + REPORT_INTERVAL, "Too soon");
        require(
            validators >= validatorsReported && validators <= validatorsDeposited,
            "Invalid validators"
        );
        uint256 before = totalOwned();
        lastReport = block.timestamp;
        validatorsReported = validators;
        validatorsBalance = balance;
        buffer += collected;
        uint256 total = totalOwned();
        require(total <= before + Math.mulDiv(before, maxIncrease, 10000), "Increase too large");
        require(total >= before - Math.mulDiv(before, maxDecrease, 10000), "Decrease too large");
        if (collected > 0) withdrawalVault.collect(collected);
        emit Reported(validators, balance, collected, total);
    }

    /// @notice Give tokens back for ETH that can be claimed when its turn has come
    function requestWithdrawal(uint256 shares) external nonReentrant returns (uint256 id) {
        uint256 amount = amountFor(shares);
        require(amount > 0, "Amount too small");
        _burn(msg.sender, shares);
        withdrawalsRequested += amount;
        id = withdrawals.length;
        withdrawals.push(Withdrawal(msg.sender, amount, withdrawalsRequested));
        emit WithdrawalRequested(id, msg.sender, amount);
    }

    /// @notice Whether the ETH here covers this withdrawal and all before it
    function isClaimable(uint256 id) public view returns (bool) {
        Withdrawal storage withdrawal = withdrawals[id];
        return withdrawal.amount > 0 && withdrawal.cumulative <= withdrawalsPaid + buffer;
    }

    /// @notice Pay a withdrawal to the one who requested it
    function claimWithdrawal(uint256 id) external nonReentrant {
        require(isClaimable(id), "Not claimable");
        address owner = withdrawals[id].owner;
        uint256 amount = withdrawals[id].amount;
        withdrawals[id].amount = 0;
        withdrawalsPaid += amount;
        buffer -= amount;
        emit WithdrawalPaid(id, owner, amount);
        (bool success, ) = owner.call{value: amount}("");
        require(success, "Transfer failed");
    }

    function _setRoles(address newOperator, address newReporter) private {
        require(newOperator != address(0) && newReporter != address(0), "Roles required");
        (operator, reporter) = (newOperator, newReporter);
        emit RolesSet(newOperator, newReporter);
    }
}
