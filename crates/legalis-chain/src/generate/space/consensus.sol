//[forward
import {EIP712} from "@openzeppelin/contracts/utils/cryptography/EIP712.sol";
import {ECDSA} from "@openzeppelin/contracts/utils/cryptography/ECDSA.sol";

//forward]
__COMMITTEE__/// @title __NAME__
/// @notice Consensus about the blocks of a network whose messages take long
/// @dev Validators agree on one block after the other. A proposal has `ROUND_SECONDS` to be
/// confirmed by a quorum; without one, any validator can propose again
//[forward
contract __NAME__ is Committee, EIP712 {
//forward]
//[!forward
contract __NAME__ is Committee {
//!forward]
    string public networkName = "__NETWORK__";
    /// @notice Most seconds that a message takes
    uint256 public constant MAX_LATENCY = __LATENCY__;
    /// @notice Seconds for the confirmations of a proposal
    uint256 public constant ROUND_SECONDS = __ROUND__;
    uint256 public constant MIN_VALIDATORS = __MINIMUM__;
    /// @notice Confirmations that make a block final: more than two thirds of the validators, and
    /// at least `MIN_VALIDATORS`
    uint256 public immutable quorum;

    struct Block {
        bytes32 blockHash;
        uint256 height;
        uint256 timestamp;
        uint256 confirmations;
        bool finalized;
    }

    /// @notice All proposals, by number
    mapping(uint256 => Block) public blocks;
    /// @dev Bit i is set when member i has confirmed
    mapping(uint256 => uint256) private confirmed;
    uint256 public blockCount;
    /// @notice Height that is being agreed on
    uint256 public height;
    /// @notice The final block of a height
    mapping(uint256 => bytes32) public finalHash;
//[forward
    /// @notice Type of the confirmation that a validator signs
    bytes32 public constant CONFIRMATION_TYPEHASH =
        keccak256("Confirmation(uint256 blockId,bytes32 blockHash)");
//forward]

    event BlockProposed(uint256 indexed blockId, uint256 indexed height, bytes32 blockHash, address proposer);
    event BlockConfirmed(uint256 indexed blockId, address indexed validator, uint256 confirmations);
//[optimistic
    event BlockOptimisticallyConfirmed(uint256 indexed blockId);
//optimistic]
    event BlockFinalized(uint256 indexed blockId, uint256 indexed height, bytes32 blockHash);

//[forward
    constructor(address[] memory validators) Committee(validators) EIP712("__NAME__", "1") {
//forward]
//[!forward
    constructor(address[] memory validators) Committee(validators) {
//!forward]
        require(validators.length >= MIN_VALIDATORS, "Too few validators");
        uint256 supermajority = validators.length * 2 / 3 + 1;
        quorum = supermajority > MIN_VALIDATORS ? supermajority : MIN_VALIDATORS;
    }

    /// @notice Propose the next block, and confirm it
    function proposeBlock(bytes32 blockHash) external onlyMember returns (uint256 blockId) {
        require(blockHash != bytes32(0), "Empty hash");
        require(blockCount == 0 || !_isOpen(blockCount - 1), "Round running");
        blockId = blockCount++;
        blocks[blockId] = Block(blockHash, height, block.timestamp, 0, false);
        emit BlockProposed(blockId, height, blockHash, msg.sender);
        _confirm(blockId, msg.sender);
    }

    /// @notice Confirm the current proposal
    function confirmBlock(uint256 blockId) external onlyMember {
        _confirm(blockId, msg.sender);
    }

//[forward
    /// @notice Hand in a confirmation that a validator signed and somebody carried here
    function forwardConfirmation(uint256 blockId, address validator, bytes calldata signature) external {
        require(isMember(validator), "Not a member");
        bytes32 digest = _hashTypedDataV4(
            keccak256(abi.encode(CONFIRMATION_TYPEHASH, blockId, blocks[blockId].blockHash))
        );
        require(ECDSA.recoverCalldata(digest, signature) == validator, "Not signed by the validator");
        _confirm(blockId, validator);
    }

//forward]
    function isBlockFinalized(uint256 blockId) external view returns (bool) {
        return blocks[blockId].finalized;
    }

//[optimistic
    /// @notice Whether `MIN_VALIDATORS` have confirmed a proposal
    /// @dev It is likely to become final, no more: another one can take its place
    function isOptimisticallyConfirmed(uint256 blockId) external view returns (bool) {
        return blocks[blockId].finalized
            || (_isOpen(blockId) && blocks[blockId].confirmations >= MIN_VALIDATORS);
    }

//optimistic]
    function hasConfirmed(uint256 blockId, uint256 memberIndex) external view returns (bool) {
        return (confirmed[blockId] >> memberIndex) & 1 == 1;
    }

    /// @dev Whether a proposal is the current one and its time is not over
    function _isOpen(uint256 blockId) private view returns (bool) {
        return blockId + 1 == blockCount
            && !blocks[blockId].finalized
            && block.timestamp <= blocks[blockId].timestamp + ROUND_SECONDS;
    }

    function _confirm(uint256 blockId, address validator) private {
        require(_isOpen(blockId), "Not the current proposal");
        confirmed[blockId] = _confirmedBy(confirmed[blockId], validator);
        Block storage proposal = blocks[blockId];
        proposal.confirmations++;
        emit BlockConfirmed(blockId, validator, proposal.confirmations);
//[optimistic
        if (proposal.confirmations == MIN_VALIDATORS) {
            emit BlockOptimisticallyConfirmed(blockId);
        }
//optimistic]
        if (proposal.confirmations >= quorum) {
            proposal.finalized = true;
            finalHash[height] = proposal.blockHash;
            emit BlockFinalized(blockId, height, proposal.blockHash);
            height++;
        }
    }
}
