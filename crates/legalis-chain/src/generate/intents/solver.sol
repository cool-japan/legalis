/// @dev Carries out intents
interface IIntentSolver {
    /// @notice Bring about the outcome of an intent, with the ether that comes along
    /// @param intentId The name of the intent at the contract that calls
    /// @param instructions What the owner of the intent and the solver agreed on
    function solve(bytes32 intentId, bytes calldata instructions) external payable;
}

