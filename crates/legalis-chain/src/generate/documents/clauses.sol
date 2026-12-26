/// @title __NAME__ - Register of Legal Clauses
/// @notice Jurisdiction: __JURISDICTION__
/// @dev Keeps the texts of clauses that the admin adds. It judges none of them: whether a clause
/// is valid, readable or advisable is for people to say.
contract __NAME__ {
    /// @notice Legal clause
    struct Clause {
        uint8 clauseType;
        uint32 version;
        bool optimized;
        /// Bytes of the text
        uint256 length;
        /// keccak256 of the text
        bytes32 digest;
        /// Empty when only the digest is kept
        string text;
    }

    uint8 public constant LIABILITY = 0;
    uint8 public constant PAYMENT = 1;
    uint8 public constant TERMINATION = 2;
    uint8 public constant DISPUTE_RESOLUTION = 3;
    uint8 public constant FORCE_MAJEURE = 4;
    /// @notice The types that this contract takes: bit n for type n
    uint256 public constant CLAUSE_TYPES = __TYPES__;

    address public immutable admin;
    mapping(uint256 => Clause) public clauses;
    uint256 public clauseCount;
    mapping(uint8 => uint256) private countOf;

    event ClauseAdded(uint256 indexed clauseId, uint8 indexed clauseType, bytes32 digest);

    modifier onlyAdmin() {
        require(msg.sender == admin, "Not authorized");
        _;
    }

    constructor() {
        admin = msg.sender;
    }

    /// @notice Whether this contract takes clauses of a type
    function takes(uint8 clauseType) public pure returns (bool) {
        return (CLAUSE_TYPES >> clauseType) & 1 == 1;
    }

    /// @notice Add legal clause
    function addClause(uint8 clauseType, string calldata text) external onlyAdmin returns (uint256) {
        require((CLAUSE_TYPES >> clauseType) & 1 == 1, "Clause type not taken");
        require(bytes(text).length > 0, "Empty text");

        uint256 clauseId = clauseCount++;
        countOf[clauseType]++;
        bytes32 digest = keccak256(bytes(text));
        clauses[clauseId] = Clause(clauseType, 1, false, bytes(text).length, digest, text);
        emit ClauseAdded(clauseId, clauseType, digest);
        return clauseId;
    }

    /// @notice Whether a text is, byte for byte, the present text of a clause
    function isTextOf(uint256 clauseId, string calldata text) external view returns (bool) {
        require(clauseId < clauseCount, "No such clause");
        return clauses[clauseId].digest == keccak256(bytes(text));
    }

    /// @notice Get clause count by type
    function getClauseCountByType(uint8 clauseType) external view returns (uint256) {
        return countOf[clauseType];
    }
