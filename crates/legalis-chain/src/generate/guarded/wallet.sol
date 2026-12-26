/// @title __NAME__
/// @notice Wallet whose transactions need the confirmation of several owners
contract __NAME__ {
    struct Transaction {
        address to;
        uint256 value;
        bytes data;
        bool executed;
        uint256 confirmations;
    }

    /// @notice Owners that have to confirm a transaction
    uint256 public constant required = __REQUIRED__;
    address[] public owners;
    mapping(address => bool) public isOwner;
//[limit
    /// @notice Most wei that leave the wallet in a day (UTC)
    uint256 public constant dailyLimit = __LIMIT__;
    uint256 public spentToday;
    uint256 public lastDay;
//limit]

    Transaction[] public transactions;
    mapping(uint256 => mapping(address => bool)) public confirmations;

    event Deposit(address indexed sender, uint256 value);
    event Submission(uint256 indexed transactionId);
    event Confirmation(address indexed sender, uint256 indexed transactionId);
    event Revocation(address indexed sender, uint256 indexed transactionId);
    event Execution(uint256 indexed transactionId);

    modifier onlyOwner() {
        require(isOwner[msg.sender], "Not owner");
        _;
    }

    modifier pending(uint256 transactionId) {
        require(transactionId < transactions.length, "Transaction does not exist");
        require(!transactions[transactionId].executed, "Transaction already executed");
        _;
    }

    constructor() {
__OWNERS__    }

    receive() external payable {
        emit Deposit(msg.sender, msg.value);
    }

    /// @notice Propose a transaction and confirm it
    function submitTransaction(address to, uint256 value, bytes calldata data)
        external
        onlyOwner
        returns (uint256 transactionId)
    {
        require(to != address(0), "Invalid recipient");
//[limit
        // It could never be executed
        require(value <= dailyLimit, "Above the daily limit");
//limit]
        transactionId = transactions.length;
        transactions.push(Transaction(to, value, data, false, 0));
        emit Submission(transactionId);
        confirmTransaction(transactionId);
    }

    function confirmTransaction(uint256 transactionId) public onlyOwner pending(transactionId) {
        require(!confirmations[transactionId][msg.sender], "Transaction already confirmed");
        confirmations[transactionId][msg.sender] = true;
        transactions[transactionId].confirmations += 1;
        emit Confirmation(msg.sender, transactionId);
    }

    /// @notice Take back a confirmation
    function revokeConfirmation(uint256 transactionId) external onlyOwner pending(transactionId) {
        require(confirmations[transactionId][msg.sender], "Transaction not confirmed");
        confirmations[transactionId][msg.sender] = false;
        transactions[transactionId].confirmations -= 1;
        emit Revocation(msg.sender, transactionId);
    }

    /// @notice Carry out a transaction that enough owners have confirmed
    /// @dev When the call fails, nothing changes, and it can be tried again
    function executeTransaction(uint256 transactionId) external onlyOwner pending(transactionId) {
        Transaction storage txn = transactions[transactionId];
        require(txn.confirmations >= required, "Not enough confirmations");
//[limit
        uint256 today = block.timestamp / 1 days;
        if (today > lastDay) {
            lastDay = today;
            spentToday = 0;
        }
        require(txn.value <= dailyLimit - spentToday, "Daily limit reached");
        spentToday += txn.value;
//limit]
        txn.executed = true;
        emit Execution(transactionId);
        (bool success, ) = txn.to.call{value: txn.value}(txn.data);
        require(success, "Transaction failed");
    }

    function getOwners() external view returns (address[] memory) {
        return owners;
    }

    function getTransactionCount() external view returns (uint256) {
        return transactions.length;
    }
}
