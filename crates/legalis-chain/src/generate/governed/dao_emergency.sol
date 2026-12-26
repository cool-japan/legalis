
    /// @notice Make a call without a vote in emergency mode
    function executeEmergencyAction(address target, bytes calldata data)
        external
        returns (bytes memory)
    {
        require(msg.sender == guardian, "Not authorized");
        require(emergencyMode, "Not in emergency mode");
        require(target.code.length > 0, "The target is no contract");
        (bool success, bytes memory result) = target.call(data);
        require(success, "Emergency action failed");
        emit EmergencyActionExecuted(target, msg.sender, block.timestamp);
        return result;
    }

    /// @notice Enable emergency mode
    function enableEmergencyMode() external {
        require(msg.sender == guardian, "Not authorized");
        emergencyMode = true;
        emit EmergencyModeEnabled(block.timestamp);
    }

    /// @notice Disable emergency mode
    function disableEmergencyMode() external {
        require(msg.sender == guardian, "Not authorized");
        emergencyMode = false;
        emit EmergencyModeDisabled(block.timestamp);
    }

    /// @notice Name another guardian by a vote; address(0) ends all emergency actions
    function setGuardian(address newGuardian) external onlyGovernance {
        guardian = newGuardian;
        emergencyMode = false;
        emit GuardianSet(newGuardian);
    }

