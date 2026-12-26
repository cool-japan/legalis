
    event ClauseOptimized(uint256 indexed clauseId, bytes32 digest, uint256 storageSlotsFreed, string text);

    /// @notice Keep only the digest of a clause. The text goes into the event of this call,
    /// where contracts cannot read it; `isTextOf` tells whether a text is the right one
    /// @return slots Slots of the storage that held the text and are empty now
    function optimizeClause(uint256 clauseId) external onlyAdmin returns (uint256 slots) {
        require(clauseId < clauseCount, "No such clause");
        Clause storage clause = clauses[clauseId];
        require(!clause.optimized, "Already optimized");

        // Up to 31 bytes are in one slot with their length; more have slots of their own.
        slots = clause.length < 32 ? 1 : 1 + (clause.length + 31) / 32;
        string memory text = clause.text;
        clause.optimized = true;
        delete clause.text;
        emit ClauseOptimized(clauseId, clause.digest, slots, text);
    }
