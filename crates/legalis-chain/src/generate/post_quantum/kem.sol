
    /// @notice Register or replace the keys of the caller
    function registerParty(bytes calldata encapsulationKey, bytes calldata signatureKey) external {
        require(encapsulationKey.length == PUBLIC_KEY_LENGTH, "Invalid encapsulation key");
        require(signatureKey.length > 0, "Signature key required");
        _parties[msg.sender] = Party(encapsulationKey, signatureKey);
        emit PartyRegistered(msg.sender, encapsulationKey, signatureKey);
    }

    /// @notice The registered keys of an account
    function partyKeys(address party) external view returns (bytes memory, bytes memory) {
        return (_parties[party].encapsulationKey, _parties[party].signatureKey);
    }

    /// @notice The number of a session that the initiator opens with the salt
    function sessionIdOf(address initiator, bytes32 salt) public view returns (bytes32) {
        return keccak256(abi.encode(block.chainid, address(this), initiator, salt));
    }

    /// @notice What both sides have to agree on: the session, the parties, the key and the capsule
    function transcriptOf(bytes32 sessionId, address initiator, address responder, bytes calldata capsule)
        public view returns (bytes32)
    {
        return keccak256(abi.encode(
            "__SCHEME__ session",
            sessionId,
            initiator,
            responder,
            keccak256(_parties[responder].encapsulationKey),
            keccak256(capsule)
        ));
    }

    /// @notice Open a session with a capsule for the registered key of the responder
    /// @dev Off-chain the initiator computes, without telling anybody,
    ///   confirmation = keccak256(abi.encode("confirmation", transcript, sharedSecret))
    /// and never uses that value for anything else.
    /// @param confirmationHash keccak256(abi.encode(confirmation))
    /// @param signature Post-quantum signature of keccak256(abi.encode("open", transcript,
    /// confirmationHash)) with the signature key of the caller
    function storeKemCapsule(
        bytes32 salt,
        address responder,
        bytes calldata capsule,
        bytes32 confirmationHash,
        bytes calldata signature
    ) external returns (bytes32 sessionId) {
        require(capsule.length == CAPSULE_LENGTH, "Invalid capsule");
        require(responder != msg.sender, "Same party");
        require(_parties[responder].encapsulationKey.length > 0, "Responder not registered");
        sessionId = sessionIdOf(msg.sender, salt);
        require(sessions[sessionId].initiator == address(0), "Session exists");

        bytes32 transcript = transcriptOf(sessionId, msg.sender, responder, capsule);
        _requireSigned(keccak256(abi.encode("open", transcript, confirmationHash)), signature);
        sessions[sessionId] = Session(msg.sender, responder, transcript, confirmationHash, false);
        kemCapsules[sessionId] = capsule;
        emit CapsuleStored(sessionId, msg.sender, responder);
    }

    /// @notice The responder shows that it found the same shared secret in the capsule
    /// @dev The confirmation is public from now on; it tells nothing about the shared secret,
    /// which is a random 256-bit value
    /// @param confirmation As in storeKemCapsule, computed from the responder's shared secret
    /// @param signature Post-quantum signature of keccak256(abi.encode("confirm", transcript,
    /// confirmation)) with the signature key of the caller
    function verifySharedSecret(bytes32 sessionId, bytes32 confirmation, bytes calldata signature) external {
        Session storage session = sessions[sessionId];
        require(session.responder == msg.sender, "Not the responder");
        require(!session.established, "Already established");
        require(keccak256(abi.encode(confirmation)) == session.confirmationHash, "Secret not confirmed");
        _requireSigned(keccak256(abi.encode("confirm", session.transcript, confirmation)), signature);
        session.established = true;
        emit SharedSecretEstablished(sessionId);
    }

    /// @dev Requires a post-quantum signature of the caller
    function _requireSigned(bytes32 messageHash, bytes calldata signature) private view {
        bytes memory key = _parties[msg.sender].signatureKey;
        require(key.length > 0, "Not registered");
        require(pqVerifier.verify(key, messageHash, signature), "Invalid post-quantum signature");
    }
