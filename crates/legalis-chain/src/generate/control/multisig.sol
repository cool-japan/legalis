/// @title __NAME__
/// @notice A wallet that acts when enough of its signers agree
/// @dev Signers and threshold change only by a transaction of the wallet to itself
contract __NAME__ {
    struct Transaction {
        address to;
        uint256 value;
        bytes data;
        bool executed;
        /// @dev When enough signers had confirmed, 0 while they have not
        uint256 approvedAt;
    }

//[timelock
    /// @notice Seconds between the last confirmation that is needed and the execution
    uint256 public constant TIMELOCK_DELAY = __DELAY__;
//timelock]
    /// @notice Most signers of the wallet
    uint256 public constant MAX_SIGNERS = 50;

    address[] public signers;
    uint256 public threshold;
    Transaction[] public transactions;

    /// @dev Which appointment of a signer is in force, 0 for none. A signer who
    /// is removed and appointed again has to confirm again.
    mapping(address => uint256) private appointment;
    uint256 private appointments;
    mapping(uint256 => mapping(address => uint256)) private confirmedAs;

    event SignerAdded(address indexed signer);
    event SignerRemoved(address indexed signer);
    event ThresholdChanged(uint256 threshold);
    event TransactionSubmitted(uint256 indexed txId);
    event TransactionConfirmed(uint256 indexed txId, address indexed signer);
    event ConfirmationRevoked(uint256 indexed txId, address indexed signer);
    event TransactionApproved(uint256 indexed txId, uint256 executableFrom);
    event TransactionExecuted(uint256 indexed txId);

    modifier onlySigner() {
        require(isSigner(msg.sender), "Not a signer");
        _;
    }

    modifier onlyWallet() {
        require(msg.sender == address(this), "Only the wallet itself");
        _;
    }

    constructor(__CONSTRUCTOR__) payable {
__SIGNERS__        _setThreshold(__THRESHOLD__);
    }

    receive() external payable {}

    /// @notice Submit a transaction, and confirm it
    function submitTransaction(address to, uint256 value, bytes calldata data)
        external
        onlySigner
        returns (uint256 txId)
    {
        require(to != address(0), "Invalid target");
        txId = transactions.length;
        transactions.push(Transaction(to, value, data, false, 0));
        emit TransactionSubmitted(txId);
        confirmTransaction(txId);
    }

    /// @notice Confirm a transaction
    function confirmTransaction(uint256 txId) public onlySigner {
        Transaction storage transaction = _pending(txId);
        require(!isConfirmed(txId, msg.sender), "Already confirmed");
        // Fewer were enough before: the time runs from now.
        if (confirmationCount(txId) < threshold) {
            transaction.approvedAt = 0;
        }
        confirmedAs[txId][msg.sender] = appointment[msg.sender];
        emit TransactionConfirmed(txId, msg.sender);
        if (transaction.approvedAt == 0 && confirmationCount(txId) >= threshold) {
            _approve(txId, transaction);
        }
    }

    /// @notice Take a confirmation back
    function revokeConfirmation(uint256 txId) external onlySigner {
        Transaction storage transaction = _pending(txId);
        require(isConfirmed(txId, msg.sender), "Not confirmed");
        delete confirmedAs[txId][msg.sender];
        if (confirmationCount(txId) < threshold) {
            transaction.approvedAt = 0;
        }
        emit ConfirmationRevoked(txId, msg.sender);
    }

    /// @notice Note that a transaction has enough confirmations since the threshold was lowered
    function approveTransaction(uint256 txId) external onlySigner {
        Transaction storage transaction = _pending(txId);
        require(transaction.approvedAt == 0, "Already approved");
        require(confirmationCount(txId) >= threshold, "Not enough confirmations");
        _approve(txId, transaction);
    }

    /// @notice Execute a transaction that enough signers have confirmed
    function executeTransaction(uint256 txId) external onlySigner returns (bytes memory result) {
        Transaction storage transaction = _pending(txId);
        require(confirmationCount(txId) >= threshold, "Not enough confirmations");
        require(transaction.approvedAt != 0, "Not approved");
//[timelock
        require(block.timestamp >= transaction.approvedAt + TIMELOCK_DELAY, "Timelock not over");
//timelock]
        require(transaction.data.length == 0 || transaction.to.code.length > 0, "Target has no code");
        transaction.executed = true;
        bool success;
        (success, result) = transaction.to.call{value: transaction.value}(transaction.data);
        if (!success) {
            require(result.length > 0, "Execution failed");
            assembly { revert(add(result, 32), mload(result)) }
        }
        emit TransactionExecuted(txId);
    }

    /// @notice Appoint a signer, by a transaction of the wallet to itself
    function addSigner(address signer) external onlyWallet {
        _addSigner(signer);
    }

    /// @notice Remove a signer, whose confirmations no longer count
    function removeSigner(address signer) external onlyWallet {
        require(isSigner(signer), "Not a signer");
        require(signers.length > threshold, "Threshold not reachable");
        for (uint256 i = 0; i < signers.length; i++) {
            if (signers[i] == signer) {
                signers[i] = signers[signers.length - 1];
                signers.pop();
                break;
            }
        }
        delete appointment[signer];
        emit SignerRemoved(signer);
    }

    /// @notice Change how many signers have to agree
    function changeThreshold(uint256 newThreshold) external onlyWallet {
        _setThreshold(newThreshold);
    }

    function isSigner(address account) public view returns (bool) {
        return appointment[account] != 0;
    }

    /// @notice Whether the confirmation of an account counts for a transaction
    function isConfirmed(uint256 txId, address signer) public view returns (bool) {
        return isSigner(signer) && confirmedAs[txId][signer] == appointment[signer];
    }

    /// @notice How many of the present signers have confirmed a transaction
    function confirmationCount(uint256 txId) public view returns (uint256 count) {
        for (uint256 i = 0; i < signers.length; i++) {
            if (isConfirmed(txId, signers[i])) {
                count++;
            }
        }
    }

    function getSigners() external view returns (address[] memory) {
        return signers;
    }

    function transactionCount() external view returns (uint256) {
        return transactions.length;
    }

    function _pending(uint256 txId) private view returns (Transaction storage transaction) {
        require(txId < transactions.length, "Unknown transaction");
        transaction = transactions[txId];
        require(!transaction.executed, "Already executed");
    }

    function _approve(uint256 txId, Transaction storage transaction) private {
        transaction.approvedAt = block.timestamp;
//[timelock
        emit TransactionApproved(txId, block.timestamp + TIMELOCK_DELAY);
//timelock]
//[!timelock
        emit TransactionApproved(txId, block.timestamp);
//!timelock]
    }

    function _addSigner(address signer) private {
        require(signer != address(0) && signer != address(this), "Invalid signer");
        require(!isSigner(signer), "Duplicate signer");
        require(signers.length < MAX_SIGNERS, "Too many signers");
        signers.push(signer);
        appointment[signer] = ++appointments;
        emit SignerAdded(signer);
    }

    function _setThreshold(uint256 newThreshold) private {
        require(newThreshold > 0 && newThreshold <= signers.length, "Invalid threshold");
        threshold = newThreshold;
        emit ThresholdChanged(newThreshold);
    }
}
