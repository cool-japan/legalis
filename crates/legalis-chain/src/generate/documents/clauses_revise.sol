
    event ClauseRevised(uint256 indexed clauseId, uint32 version, bytes32 previousDigest, bytes32 digest);

    /// @notice Replace the text of a clause, for one that is easier to read. That it is, and
    /// means the same, is what the admin says; the events keep the digest of every version
    function reviseClause(uint256 clauseId, string calldata text) external onlyAdmin {
        require(clauseId < clauseCount, "No such clause");
        require(bytes(text).length > 0, "Empty text");
        Clause storage clause = clauses[clauseId];
        bytes32 previous = clause.digest;
        bytes32 digest = keccak256(bytes(text));
        require(digest != previous, "Same text");

        clause.version++;
        clause.optimized = false;
        clause.length = bytes(text).length;
        clause.digest = digest;
        clause.text = text;
        emit ClauseRevised(clauseId, clause.version, previous, digest);
    }
