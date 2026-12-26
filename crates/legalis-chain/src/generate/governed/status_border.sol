
    /// @notice Set whether one jurisdiction recognises a status from another
    function setCrossBorderRecognition(
        string calldata fromJurisdiction,
        string calldata toJurisdiction,
        bool recognized
    ) external onlyAdmin {
        recognitionRegistry[fromJurisdiction][toJurisdiction] = recognized;
        emit CrossBorderRecognitionSet(fromJurisdiction, toJurisdiction, recognized);
    }

    /// @notice Whether the holder has a valid status that the jurisdiction recognises
    function isRecognizedIn(address holder, string calldata targetJurisdiction)
        external view returns (bool)
    {
        return isValid(holder)
            && recognitionRegistry[statuses[holder].jurisdiction][targetJurisdiction];
    }
