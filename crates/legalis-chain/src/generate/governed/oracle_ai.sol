/// @title __NAME__
/// @notice Takes questions to a model that runs off-chain and keeps the answers of its oracle
/// @dev The contract trusts the oracle: it cannot tell whether the model gave the answer
contract __NAME__ {
    /// @notice Most inputs of a request
    uint256 public constant MAX_INPUTS = 32;
    /// @notice Longest result in bytes
    uint256 public constant MAX_RESULT_LENGTH = 1024;

    address public immutable owner;
    address public oracleAddress;
    string public modelId = "__MODEL__";

    struct InferenceRequest {
        address requester;
        uint256[] inputs;
        uint256 timestamp;
        bool fulfilled;
        bytes result;
    }

    mapping(bytes32 => InferenceRequest) public requests;
    uint256 public requestCount;

    event InferenceRequested(bytes32 indexed requestId, address requester, uint256[] inputs);
    event InferenceFulfilled(bytes32 indexed requestId, bytes result);
    event OracleUpdated(address oldOracle, address newOracle);

    constructor(__PARAMETERS__) {
        address firstOracle = __ORACLE__;
        require(firstOracle != address(0), "Oracle required");
        owner = msg.sender;
        oracleAddress = firstOracle;
    }

    /// @notice Request an inference
    function requestInference(uint256[] calldata inputs) external returns (bytes32 requestId) {
        require(inputs.length <= MAX_INPUTS, "Too many inputs");
        requestId = keccak256(abi.encode(block.chainid, address(this), requestCount++));
        InferenceRequest storage request = requests[requestId];
        request.requester = msg.sender;
        request.inputs = inputs;
        request.timestamp = block.timestamp;
        emit InferenceRequested(requestId, msg.sender, inputs);
    }

    /// @notice Store the answer to a request, once
    function fulfillInference(bytes32 requestId, bytes calldata result) external {
        require(msg.sender == oracleAddress, "Not oracle");
        InferenceRequest storage request = requests[requestId];
        require(request.requester != address(0), "Unknown request");
        require(!request.fulfilled, "Already fulfilled");
        require(result.length > 0 && result.length <= MAX_RESULT_LENGTH, "Invalid result");
        request.fulfilled = true;
        request.result = result;
        emit InferenceFulfilled(requestId, result);
    }

    /// @notice The inputs of a request
    function getInputs(bytes32 requestId) external view returns (uint256[] memory) {
        return requests[requestId].inputs;
    }

    /// @notice The answer to a request that has one
    function getResult(bytes32 requestId) external view returns (bytes memory) {
        require(requests[requestId].fulfilled, "Not fulfilled");
        return requests[requestId].result;
    }

    /// @notice Name another oracle
    function updateOracle(address newOracle) external {
        require(msg.sender == owner, "Not authorized");
        require(newOracle != address(0), "Oracle required");
        emit OracleUpdated(oracleAddress, newOracle);
        oracleAddress = newOracle;
    }
}
