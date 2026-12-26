    /// @notice An arbitrable contract creates a dispute and pays arbitrationCost
    /// @dev Evidence belongs to the arbitrable contract (ERC-1497). The extra data are not used
    /// @param _choices Rulings from 1 to this number are possible, and 0 for none
    function createDispute(uint256 _choices, bytes calldata)
        external payable override returns (uint256 disputeID)
    {
        disputeID = _open(_choices);
        emit DisputeCreation(disputeID, IArbitrable(msg.sender));
    }

    /// @notice What a dispute costs
    function arbitrationCost(bytes calldata) external view override returns (uint256) {
        return PANEL_SIZE * feePerArbitrator;
    }

    /// @notice Whether a ruling can be appealed or is final
    function disputeStatus(uint256 _disputeID) external view override returns (DisputeStatus) {
        require(_disputeID < disputeCount, "No such dispute");
        Dispute storage dispute = disputes[_disputeID];
        if (dispute.phase == Phase.Closed) return DisputeStatus.Solved;
        return _appealable(dispute) ? DisputeStatus.Appealable : DisputeStatus.Waiting;
    }

    /// @notice The ruling so far, which can still change by an appeal
    function currentRuling(uint256 _disputeID) external view override returns (uint256) {
        require(_disputeID < disputeCount, "No such dispute");
        return disputes[_disputeID].ruling;
    }

    /// @notice First and last block in which an appeal is possible, or zeros
    function appealPeriod(uint256 _disputeID) external view override returns (uint256 start, uint256 end) {
        Dispute storage dispute = disputes[_disputeID];
        if (_appealable(dispute)) {
            return (dispute.deadline - EVIDENCE_PERIOD, dispute.deadline);
        }
    }

    /// @notice What an appeal costs
    function appealCost(uint256 _disputeID, bytes calldata) public view override returns (uint256) {
        return (2 * _rounds[_disputeID][disputes[_disputeID].round].size + 1) * feePerArbitrator;
    }

    /// @notice The arbitrable contract takes its dispute to a new and larger panel
    function appeal(uint256 _disputeID, bytes calldata) external payable override {
        Dispute storage dispute = disputes[_disputeID];
        require(msg.sender == dispute.creator, "Not the arbitrable contract");
        require(_appealable(dispute), "No appeal possible");
        emit AppealDecision(_disputeID, IArbitrable(msg.sender));
        _startRound(_disputeID, dispute.round + 1, 2 * _rounds[_disputeID][dispute.round].size + 1);
    }

    function _appealable(Dispute storage dispute) private view returns (bool) {
        return dispute.phase == Phase.Decided && dispute.appealable && block.number <= dispute.deadline;
    }

    function _isParty(uint256 disputeId, address account) private view returns (bool) {
        return account == disputes[disputeId].creator;
    }
