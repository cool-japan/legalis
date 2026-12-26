    /// @notice An arbitrable contract creates a dispute; it approved the fee to this contract
    /// @dev Rulings are numbered as in Aragon Court: 2 refused, 3 and up for the possible rulings
    function createDispute(uint256 _possibleRulings, bytes calldata _metadata)
        external override returns (uint256 disputeId)
    {
        disputeId = _open(_possibleRulings);
        emit DisputeCreated(disputeId, msg.sender, _possibleRulings, _metadata);
    }

    /// @notice The arbitrable contract ends the evidence phase early
    function closeEvidencePeriod(uint256 _disputeId) external override {
        Dispute storage dispute = disputes[_disputeId];
        require(msg.sender == dispute.creator, "Not the arbitrable contract");
        require(
            dispute.phase == Phase.Evidence && block.number < dispute.deadline,
            "Not in evidence phase"
        );
        dispute.deadline = block.number;
        _rounds[_disputeId][dispute.round].drawBlock = block.number;
    }

    /// @notice Who gets which fee for a dispute
    function getDisputeFees() external view override returns (address, IERC20, uint256) {
        return (address(this), feeToken, PANEL_SIZE * feePerArbitrator);
    }

    /// @notice There are no subscriptions
    function getSubscriptionFees(address) external view override returns (address, IERC20, uint256) {
        return (address(this), feeToken, 0);
    }

    function _isParty(uint256 disputeId, address account) private view returns (bool) {
        return account == disputes[disputeId].creator;
    }
