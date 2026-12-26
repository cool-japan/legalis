//[attested
__ATTESTED__
//attested]
/// @title __NAME__
/// @notice Register of carbon credits (__KIND__)
//[attested
/// @dev A registered signer, the verifier, confirms with an EIP-712 statement that a credit
/// stands in a registry under a serial, and that nobody else can use it there. The contract
/// trusts the signers with this.
//attested]
//[!attested
/// @dev The admin confirms that a credit stands in a registry under a serial, and that nobody
/// else can use it there. The contract trusts the admin with this.
//!attested]
contract __NAME__ __BASE__{
    struct CarbonCredit {
        address issuer;
        uint256 tokens;
        /// @dev Hash of the name of the registry and the serial there
        bytes32 registryEntry;
        uint256 issuedAt;
        bool verified;
    }

    /// @notice CO2 equivalent of a token in kilograms
    uint256 public constant CO2_PER_TOKEN = __CO2__;
    mapping(uint256 => CarbonCredit) public credits;
    uint256 public totalCredits;
    mapping(uint256 creditId => mapping(address holder => uint256)) public balanceOf;
    /// @notice Whether a registry entry is used up by a verified credit
    mapping(bytes32 => bool) public registryEntryUsed;
//[retire
    /// @notice Tokens that are used up
    uint256 public totalRetired;
    mapping(uint256 creditId => mapping(address holder => uint256)) public retiredBy;
//retire]
//[!attested
    address public immutable admin;
//!attested]

    event CreditIssued(uint256 indexed creditId, address indexed issuer, uint256 tokens, bytes32 registryEntry);
    event CreditVerified(uint256 indexed creditId);
    event CreditTransferred(uint256 indexed creditId, address indexed from, address indexed to, uint256 tokens);
//[retire
    event CreditRetired(uint256 indexed creditId, address indexed holder, uint256 tokens, string beneficiary);
//retire]

__DECLARATION__
//[attested
    constructor(__PARAMETER__) __INITIALIZER__ {}
//attested]
//[!attested
    constructor() {
        admin = msg.sender;
    }
//!attested]

    /// @notice Enter a credit. It is worth nothing before it is verified.
    function issueCredit(uint256 tokens, bytes32 registryEntry) external returns (uint256 creditId) {
        require(tokens > 0 && tokens <= type(uint128).max, "Invalid amount");
        require(registryEntry != bytes32(0), "Registry entry required");
        creditId = totalCredits++;
        credits[creditId] = CarbonCredit(msg.sender, tokens, registryEntry, block.timestamp, false);
        emit CreditIssued(creditId, msg.sender, tokens, registryEntry);
    }

//[attested
    /// @notice Verify a credit with the statement of a verifier. Its issuer gets the tokens.
    function verifyCredit(uint256 creditId, uint256 deadline, bytes calldata signature) external {
//attested]
//[!attested
    /// @notice Verify a credit. Its issuer gets the tokens.
    function verifyCredit(uint256 creditId) external {
        require(msg.sender == admin, "Not authorized");
//!attested]
        CarbonCredit storage credit = credits[creditId];
        require(credit.issuer != address(0), "No such credit");
        require(!credit.verified, "Already verified");
        require(!registryEntryUsed[credit.registryEntry], "Registry entry already used");
__REQUIRE__
        credit.verified = true;
        registryEntryUsed[credit.registryEntry] = true;
        balanceOf[creditId][credit.issuer] = credit.tokens;
        emit CreditVerified(creditId);
        emit CreditTransferred(creditId, address(0), credit.issuer, credit.tokens);
    }

    /// @notice Give tokens of a credit to another account
    function transferCredit(uint256 creditId, address to, uint256 tokens) external {
        require(to != address(0), "Invalid recipient");
        require(tokens > 0 && balanceOf[creditId][msg.sender] >= tokens, "Not enough tokens");
        balanceOf[creditId][msg.sender] -= tokens;
        balanceOf[creditId][to] += tokens;
        emit CreditTransferred(creditId, msg.sender, to, tokens);
    }
//[retire

    /// @notice Use up tokens of the caller for good
    /// @param beneficiary For whom the emissions are offset
    function retireCredit(uint256 creditId, uint256 tokens, string calldata beneficiary) external {
        require(tokens > 0 && balanceOf[creditId][msg.sender] >= tokens, "Not enough tokens");
        balanceOf[creditId][msg.sender] -= tokens;
        retiredBy[creditId][msg.sender] += tokens;
        totalRetired += tokens;
        emit CreditRetired(creditId, msg.sender, tokens, beneficiary);
    }

    /// @notice CO2 equivalent of all retired tokens in kilograms
    function getTotalCO2Offset() external view returns (uint256) {
        return totalRetired * CO2_PER_TOKEN;
    }
//retire]
}
