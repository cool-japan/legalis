/// @dev Aragon Court: a contract that acts on rulings
interface IArbitrable {
    function rule(uint256 _disputeId, uint256 _ruling) external;
}

/// @dev Aragon Court: a contract that gives rulings
interface IArbitrator {
    function createDispute(uint256 _possibleRulings, bytes calldata _metadata) external returns (uint256);
    function closeEvidencePeriod(uint256 _disputeId) external;
    function executeRuling(uint256 _disputeId) external;
    function getDisputeFees() external view returns (address recipient, IERC20 feeToken, uint256 feeAmount);
    function getSubscriptionFees(address _subscriber)
        external view returns (address recipient, IERC20 feeToken, uint256 feeAmount);
}

