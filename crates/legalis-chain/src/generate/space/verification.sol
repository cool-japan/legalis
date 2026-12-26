//[merkle
import {MerkleProof} from "@openzeppelin/contracts/utils/cryptography/MerkleProof.sol";

//merkle]
__COMMITTEE__/// @title __NAME__
/// @notice Verification of data by verifiers whose answers take long
/// @dev Method: __METHOD__
contract __NAME__ is Committee {
    /// @notice Seconds that an answer may take
    uint256 public constant MAX_DELAY = __DELAY__;
    /// @notice For the order in which verifiers work; the contract does not use it
    string public constant PRIORITY = "__PRIORITY__";
    /// @notice Equal answers that decide, more than half of the verifiers
    uint256 public immutable threshold;

    enum Status { Pending, Verified, Failed, Expired }

    struct Request {
        /// @dev What is verified
        bytes32 dataHash;
        address requester;
        uint256 deadline;
        /// @dev What the verifiers decided
        Status status;
        uint256 approvals;
        uint256 rejections;
    }

    mapping(uint256 => Request) public requests;
    uint256 public requestCount;
    /// @dev Bit i is set when member i has answered
    mapping(uint256 => uint256) private answered;
//[checkpoint
    /// @notice Number of requests that the last verified checkpoint covers
    uint256 public verifiedCount;
    /// @notice Hash of all data up to a request: keccak256(abi.encode(hash before, dataHash))
    mapping(uint256 => bytes32) public runningHash;
//checkpoint]
//[merkle
    /// @notice Merkle roots that verifiers have confirmed
    mapping(bytes32 => uint256) public rootConfirmations;
    mapping(bytes32 => uint256) private confirmedRoots;
//merkle]
//[optimistic
    /// @notice Requests that a verifier has disputed
    mapping(uint256 => bool) public challenged;
//optimistic]
//[intermediate
    mapping(uint256 => bytes32[]) private intermediate;
//intermediate]

    event VerificationRequested(uint256 indexed requestId, bytes32 dataHash, uint256 deadline);
//[vote
    event VerificationAnswered(uint256 indexed requestId, address indexed verifier, bool success);
//vote]
    event VerificationCompleted(uint256 indexed requestId, Status status);
//[merkle
    event RootConfirmed(bytes32 indexed root, address indexed verifier, uint256 confirmations);
//merkle]
//[optimistic
    event VerificationChallenged(uint256 indexed requestId, address indexed verifier, bytes32 evidenceHash);
//optimistic]
//[intermediate
    event IntermediateResult(uint256 indexed requestId, address indexed verifier, bytes32 resultHash);
//intermediate]

    /// @param verifiers Who verifies
    /// @param needed Equal answers that decide
    constructor(address[] memory verifiers, uint256 needed) Committee(verifiers) {
        require(needed <= verifiers.length && needed * 2 > verifiers.length, "Invalid threshold");
        threshold = needed;
    }

//[!bundle
    /// @notice Ask for the verification of data with a hash
    function submitVerification(bytes32 dataHash) external returns (uint256) {
        require(dataHash != bytes32(0), "Empty hash");
        return _submit(dataHash);
    }

//!bundle]
//[bundle
    /// @notice Ask for the verification of several data that are verified together, or not at all
    /// @dev The verifiers find the hashes in the call; the request keeps the hash of them
    function submitBundle(bytes32[] calldata dataHashes) external returns (uint256) {
        require(dataHashes.length > 0 && dataHashes.length <= 1024, "Invalid bundle");
        return _submit(keccak256(abi.encodePacked(dataHashes)));
    }

    /// @notice Whether data are at a place in a bundle that was verified
    function isVerifiedInBundle(uint256 requestId, bytes32[] calldata dataHashes, uint256 index, bytes32 dataHash)
        external
        view
        returns (bool)
    {
        return getStatus(requestId) == Status.Verified
            && keccak256(abi.encodePacked(dataHashes)) == requests[requestId].dataHash
            && index < dataHashes.length
            && dataHashes[index] == dataHash;
    }

//bundle]
    function _submit(bytes32 dataHash) private returns (uint256 id) {
        id = requestCount++;
        requests[id] = Request(dataHash, msg.sender, block.timestamp + MAX_DELAY, Status.Pending, 0, 0);
//[checkpoint
        bytes32 before = id == 0 ? bytes32(0) : runningHash[id - 1];
        runningHash[id] = keccak256(abi.encode(before, dataHash));
//checkpoint]
        emit VerificationRequested(id, dataHash, block.timestamp + MAX_DELAY);
    }

//[vote
//[checkpoint
    /// @notice Answer for a request and all before it that were not refused: their data are in
    /// `runningHash`
//checkpoint]
//[!checkpoint
    /// @notice Answer whether the data of a request are right
//!checkpoint]
    function completeVerification(uint256 requestId, bool success) external onlyMember {
        _answer(requestId, success);
    }

//[batch
    /// @notice Answer several requests at once
    function completeVerifications(uint256[] calldata requestIds, bool[] calldata successes) external onlyMember {
        require(requestIds.length == successes.length, "Invalid lengths");
        for (uint256 i = 0; i < requestIds.length; i++) {
            _answer(requestIds[i], successes[i]);
        }
    }

//batch]
    function _answer(uint256 requestId, bool success) private {
        require(getStatus(requestId) == Status.Pending, "Not pending");
//[optimistic
        require(challenged[requestId], "Not challenged");
//optimistic]
        answered[requestId] = _confirmedBy(answered[requestId], msg.sender);
        Request storage request = requests[requestId];
        emit VerificationAnswered(requestId, msg.sender, success);
        if (success) {
            request.approvals++;
        } else {
            request.rejections++;
        }
        if (request.approvals >= threshold) {
            request.status = Status.Verified;
//[checkpoint
            if (requestId >= verifiedCount) {
                verifiedCount = requestId + 1;
            }
//checkpoint]
            emit VerificationCompleted(requestId, Status.Verified);
        } else if (request.rejections >= threshold) {
            request.status = Status.Failed;
            emit VerificationCompleted(requestId, Status.Failed);
        }
    }

//vote]
//[merkle
    /// @notice Confirm the root of a Merkle tree of requests that are right
    /// @dev Its leaves are keccak256(bytes.concat(keccak256(abi.encode(requestId, dataHash)))),
    /// and pairs are sorted, as in the libraries of OpenZeppelin
    function confirmRoot(bytes32 root) external onlyMember {
        confirmedRoots[root] = _confirmedBy(confirmedRoots[root], msg.sender);
        rootConfirmations[root]++;
        emit RootConfirmed(root, msg.sender, rootConfirmations[root]);
    }

    /// @notice Complete a request that is in a confirmed tree. Anybody may, with the proof
    function completeVerification(uint256 requestId, bytes32 root, bytes32[] calldata proof) public {
        require(getStatus(requestId) == Status.Pending, "Not pending");
        require(rootConfirmations[root] >= threshold, "Root not confirmed");
        bytes32 leaf = keccak256(
            bytes.concat(keccak256(abi.encode(requestId, requests[requestId].dataHash)))
        );
        require(MerkleProof.verifyCalldata(proof, root, leaf), "Not in the tree");
        requests[requestId].status = Status.Verified;
        emit VerificationCompleted(requestId, Status.Verified);
    }

//[batch
    /// @notice Complete several requests of one tree
    function completeVerifications(uint256[] calldata requestIds, bytes32 root, bytes32[][] calldata proofs) external {
        require(requestIds.length == proofs.length, "Invalid lengths");
        for (uint256 i = 0; i < requestIds.length; i++) {
            completeVerification(requestIds[i], root, proofs[i]);
        }
    }

//batch]
//merkle]
//[optimistic
    /// @notice Dispute data before their deadline; then the verifiers have to decide
    /// @param evidenceHash Hash of what shows that the data are wrong
    function challenge(uint256 requestId, bytes32 evidenceHash) external onlyMember {
        require(getStatus(requestId) == Status.Pending, "Not pending");
        require(!challenged[requestId], "Already challenged");
        require(evidenceHash != bytes32(0), "Evidence required");
        challenged[requestId] = true;
        requests[requestId].deadline = block.timestamp + MAX_DELAY;
        emit VerificationChallenged(requestId, msg.sender, evidenceHash);
    }

//optimistic]
//[intermediate
    /// @notice Store a result on the way
    function recordIntermediate(uint256 requestId, bytes32 resultHash) external onlyMember {
        require(getStatus(requestId) == Status.Pending, "Not pending");
        intermediate[requestId].push(resultHash);
        emit IntermediateResult(requestId, msg.sender, resultHash);
    }

    function getIntermediate(uint256 requestId) external view returns (bytes32[] memory) {
        return intermediate[requestId];
    }

//intermediate]
    /// @notice What is known about a request now
//[eventual
    /// @dev A request stays open until enough answers are there; `isOverdue` tells that they
    /// take longer than expected
//eventual]
//[optimistic
    /// @dev Data that nobody disputes until the deadline count as verified. Disputed ones that
    /// nobody defends until theirs count as wrong
//optimistic]
    function getStatus(uint256 requestId) public view returns (Status) {
        require(requestId < requestCount, "Unknown request");
        Request storage request = requests[requestId];
        if (request.status != Status.Pending) return request.status;
//[checkpoint
        if (requestId < verifiedCount) return Status.Verified;
//checkpoint]
//[!eventual
        if (block.timestamp > request.deadline) {
//[optimistic
            return challenged[requestId] ? Status.Failed : Status.Verified;
//optimistic]
//[!optimistic
            return Status.Expired;
//!optimistic]
        }
//!eventual]
        return Status.Pending;
    }
//[eventual

    function isOverdue(uint256 requestId) external view returns (bool) {
        return getStatus(requestId) == Status.Pending && block.timestamp > requests[requestId].deadline;
    }
//eventual]
}
