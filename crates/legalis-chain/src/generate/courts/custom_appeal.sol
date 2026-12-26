
    /// @notice What an appeal costs
    function appealCost(uint256 disputeId) public view returns (uint256) {
        return (2 * _rounds[disputeId][disputes[disputeId].round].size + 1) * feePerArbitrator;
    }

    /// @notice A party takes the dispute to a new and larger panel, with a new evidence phase
    function appeal(uint256 disputeId) external payable {
        Dispute storage dispute = disputes[disputeId];
        require(_isParty(disputeId, msg.sender), "Not a party");
        require(dispute.phase == Phase.Decided, "Not decided yet");
        require(dispute.appealable && block.number <= dispute.deadline, "No appeal possible");
        emit DisputeAppealed(disputeId, msg.sender);
        _startRound(disputeId, dispute.round + 1, 2 * _rounds[disputeId][dispute.round].size + 1);
    }
