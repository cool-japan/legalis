
    /// @notice A party has the same arbitrators vote again, after a new evidence phase
    function appeal(uint256 disputeId) external {
        Dispute storage dispute = disputes[disputeId];
        require(msg.sender == dispute.claimant || msg.sender == dispute.respondent, "Not a party");
        require(dispute.phase == Phase.Decided, "Not decided yet");
        require(dispute.round < MAX_APPEALS && block.number <= dispute.deadline, "No appeal possible");
        emit DisputeAppealed(disputeId, msg.sender);
        _startRound(dispute, dispute.round + 1);
    }
