
    /// @notice What an appeal costs
    function appealCost(uint256 disputeId) public view returns (uint256) {
        return (2 * _rounds[disputeId][disputes[disputeId].round].size + 1) * feePerArbitrator;
    }

    /// @notice Whoever pays takes the dispute to a new and larger panel
    function appeal(uint256 disputeId) external {
        Dispute storage dispute = disputes[disputeId];
        require(dispute.phase == Phase.Decided, "Not decided yet");
        require(dispute.appealable && block.number <= dispute.deadline, "No appeal possible");
        emit DisputeAppealed(disputeId, msg.sender);
        _startRound(disputeId, dispute.round + 1, 2 * _rounds[disputeId][dispute.round].size + 1);
    }
