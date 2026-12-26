
    /// @notice Set whether attestations of an authority count
    function setTrustedAuthority(address authority, bool trusted) external onlyAdmin {
        require(authority != address(0), "Authority required");
        trustedAuthorities[authority] = trusted;
        emit AuthoritySet(authority, trusted);
    }

    /// @notice What the authorities attest: exactly this status, for the next issue to the holder
    function attestationKey(
        address holder,
        bytes32 statusHash,
        uint256 validityPeriod,
        string calldata jurisdiction
    ) public view returns (bytes32) {
        return keccak256(
            abi.encode(holder, statusHash, validityPeriod, jurisdiction, issueCount[holder])
        );
    }

    /// @notice Attest a status that is to be issued, once per authority
    function addAttestation(
        address holder,
        bytes32 statusHash,
        uint256 validityPeriod,
        string calldata jurisdiction
    ) external {
        require(trustedAuthorities[msg.sender], "Not a trusted authority");
        bytes32 key = attestationKey(holder, statusHash, validityPeriod, jurisdiction);
        require(!hasAttested[key][msg.sender], "Already attested");
        hasAttested[key][msg.sender] = true;
        _attesters[key].push(msg.sender);
        emit AttestationAdded(holder, msg.sender, key);
    }

    /// @notice How many authorities that are still trusted attested the status
    function attestationCount(bytes32 key) public view returns (uint256 count) {
        address[] storage attesters = _attesters[key];
        for (uint256 i = 0; i < attesters.length; i++) {
            if (trustedAuthorities[attesters[i]]) count++;
        }
    }

