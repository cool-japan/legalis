    /// @notice Create a dispute and pay for its first round
    /// @dev Rulings: 0 none, 1 for the claimant, 2 for the respondent
    /// @param disputeHash Hash of what the dispute is about
    function createDispute(address respondent, bytes32 disputeHash) external payable returns (uint256 disputeId) {
        require(respondent != address(0) && respondent != msg.sender, "Invalid respondent");
        disputeId = _open(2);
        disputes[disputeId].respondent = respondent;
        disputes[disputeId].disputeHash = disputeHash;
        emit DisputeCreated(disputeId, msg.sender, respondent, disputeHash);
    }

    /// @notice Submit evidence, by its hash
    function submitEvidence(uint256 disputeId, bytes32 evidenceHash) external {
        Dispute storage dispute = disputes[disputeId];
        require(
            dispute.phase == Phase.Evidence && block.number < dispute.deadline,
            "Not in evidence phase"
        );
        require(_isParty(disputeId, msg.sender), "Not a party");
        emit EvidenceSubmitted(disputeId, msg.sender, evidenceHash);
    }

    function _isParty(uint256 disputeId, address account) private view returns (bool) {
        return account == disputes[disputeId].creator || account == disputes[disputeId].respondent;
    }
