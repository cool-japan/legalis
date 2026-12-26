
    mapping(uint8 => string) private recommended;

    event ClauseRecommended(uint8 indexed clauseType, string text);

    /// @notice Set the text that the admin recommends for a type; empty to recommend none
    function setRecommendation(uint8 clauseType, string calldata text) external onlyAdmin {
        require((CLAUSE_TYPES >> clauseType) & 1 == 1, "Clause type not taken");
        recommended[clauseType] = text;
        emit ClauseRecommended(clauseType, text);
    }

    /// @notice The text that the admin recommends for a type
    function recommendClause(uint8 clauseType) external view returns (string memory) {
        string memory text = recommended[clauseType];
        require(bytes(text).length > 0, "No recommendation");
        return text;
    }
