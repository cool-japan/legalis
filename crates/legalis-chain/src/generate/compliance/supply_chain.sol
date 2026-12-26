import {AccessControl} from "@openzeppelin/contracts/access/AccessControl.sol";
//[authentic
import {ECDSA} from "@openzeppelin/contracts/utils/cryptography/ECDSA.sol";
import {MessageHashUtils} from "@openzeppelin/contracts/utils/cryptography/MessageHashUtils.sol";
//authentic]

/// @title SupplyChainVerification
/// @notice Who has had a product, and what was found out about it
/// @dev The contract sees no product. It holds what the holders, inspectors and sensors have
/// stated under their keys, and lets nobody state it for another one.
contract SupplyChainVerification is AccessControl {
    bytes32 public constant MANUFACTURER_ROLE = keccak256("MANUFACTURER");
    bytes32 public constant DISTRIBUTOR_ROLE = keccak256("DISTRIBUTOR");
    bytes32 public constant QA_ROLE = keccak256("QA");
    bytes32 public constant SENSOR_ROLE = keccak256("SENSOR");

    enum ProductStatus { Created, InTransit, Received, Delivered, Recalled }

    struct Product {
        uint256 id;
        string origin;
        address manufacturer;
        uint256 createdAt;
        ProductStatus status;
        bool certified;
    }

    struct CustodyRecord {
        address from;
        address to;
        uint256 timestamp;
        string location;
    }

    struct QualityCheck {
        address inspector;
        uint256 timestamp;
        bool passed;
        string notes;
    }

    /// @notice Products by their number, from 1
    mapping(uint256 => Product) public products;
    uint256 public productCount;
    /// @notice Who has the product
    mapping(uint256 => address) public holder;
//[custody
    /// @notice Who the holder has sent the product to, and who has not confirmed it yet
    mapping(uint256 => address) public pendingHolder;
    mapping(uint256 => string) private _pendingLocation;
    mapping(uint256 => CustodyRecord[]) public custodyChain;
//custody]
//[quality
    mapping(uint256 => QualityCheck[]) public qualityChecks;
//quality]
//[certification
    mapping(uint256 => string[]) public certifications;
//certification]
//[conditions

    /// @notice Temperatures that a product has to stay within, in tenths of a degree Celsius
    struct Conditions {
        bool set;
        int16 minimum;
        int16 maximum;
        /// A sensor has reported a temperature outside of them
        bool breached;
        uint256 lastReportAt;
    }

    mapping(uint256 => Conditions) public conditions;
//conditions]
//[authentic
    /// @notice The key in the tag of a product, which signs but is never read out
    mapping(uint256 => address) public tagKey;
    mapping(uint256 => uint256) public counterfeitReports;
//authentic]

    bool public constant trackOriginEnabled = __ORIGIN__;
    bool public constant custodyChainEnabled = __CUSTODY__;
    bool public constant qaCheckpointsEnabled = __QUALITY__;
    bool public constant conditionMonitoringEnabled = __CONDITIONS__;
    bool public constant counterfeitProtectionEnabled = __AUTHENTIC__;
    bool public constant complianceCertificationEnabled = __CERTIFICATION__;

    event ProductCreated(uint256 indexed productId, string origin, address indexed manufacturer);
    event ProductRecalled(uint256 indexed productId, string reason);
//[custody
    event CustodyOffered(uint256 indexed productId, address indexed from, address indexed to);
    event CustodyTransferred(uint256 indexed productId, address indexed from, address indexed to, string location);
//custody]
//[quality
    event QualityCheckPerformed(uint256 indexed productId, address indexed inspector, bool passed);
//quality]
//[certification
    event ProductCertified(uint256 indexed productId, string certification);
//certification]
//[conditions
    event ConditionReported(uint256 indexed productId, int16 temperature, bool breached);
//conditions]
//[authentic
    event CounterfeitReported(uint256 indexed productId, address indexed reporter);
//authentic]

    constructor() {
        _grantRole(DEFAULT_ADMIN_ROLE, msg.sender);
        _grantRole(MANUFACTURER_ROLE, msg.sender);
        _grantRole(QA_ROLE, msg.sender);
    }

    /// @dev The product exists and was not recalled
    modifier onlyLive(uint256 productId) {
        _requireLive(productId);
        _;
    }

    function _requireLive(uint256 productId) private view {
        require(products[productId].id != 0, "Product does not exist");
        require(products[productId].status != ProductStatus.Recalled, "Product recalled");
    }

    /// @notice Create new product
    /// @param origin Where it is from; empty when the origin is not tracked
//[authentic
    /// @param tag The key in its tag
//authentic]
    function createProduct(
//[authentic
        string calldata origin,
        address tag
//authentic]
//[!authentic
        string calldata origin
//!authentic]
    ) external onlyRole(MANUFACTURER_ROLE) returns (uint256 productId) {
        require((bytes(origin).length > 0) == trackOriginEnabled, "Invalid origin");
        productId = ++productCount;
        products[productId] =
            Product(productId, origin, msg.sender, block.timestamp, ProductStatus.Created, false);
        holder[productId] = msg.sender;
//[authentic
        require(tag != address(0), "Tag key required");
        tagKey[productId] = tag;
//authentic]
        emit ProductCreated(productId, origin, msg.sender);
    }
//[custody

    /// @notice The holder sends the product to somebody, who has to confirm that it has arrived
    /// @param location Where it is handed over
    function transferCustody(uint256 productId, address to, string calldata location)
        external
        onlyLive(productId)
    {
        require(msg.sender == holder[productId], "Not the holder");
        require(to != address(0) && to != msg.sender, "Invalid recipient");
        require(products[productId].status != ProductStatus.Delivered, "Product delivered");
        pendingHolder[productId] = to;
        _pendingLocation[productId] = location;
        products[productId].status = ProductStatus.InTransit;
        emit CustodyOffered(productId, msg.sender, to);
    }

    /// @notice The recipient confirms that the product has arrived. With somebody who is neither
    /// manufacturer nor distributor it is delivered
    function acceptCustody(uint256 productId) external onlyLive(productId) {
        require(msg.sender == pendingHolder[productId], "Not the recipient");
        address from = holder[productId];
        string memory location = _pendingLocation[productId];
        holder[productId] = msg.sender;
        delete pendingHolder[productId];
        delete _pendingLocation[productId];
        custodyChain[productId].push(CustodyRecord(from, msg.sender, block.timestamp, location));
        products[productId].status =
            hasRole(MANUFACTURER_ROLE, msg.sender) || hasRole(DISTRIBUTOR_ROLE, msg.sender)
                ? ProductStatus.Received
                : ProductStatus.Delivered;
        emit CustodyTransferred(productId, from, msg.sender, location);
    }

    /// @notice Get custody chain
    function getCustodyChain(uint256 productId) external view returns (CustodyRecord[] memory) {
        return custodyChain[productId];
    }
//custody]
//[quality

    /// @notice Records an inspection. One that was not passed ends the certification
    function performQualityCheck(uint256 productId, bool passed, string calldata notes)
        external
        onlyRole(QA_ROLE)
        onlyLive(productId)
    {
        qualityChecks[productId].push(QualityCheck(msg.sender, block.timestamp, passed, notes));
        if (!passed) products[productId].certified = false;
        emit QualityCheckPerformed(productId, msg.sender, passed);
    }

    /// @notice Get quality checks
    function getQualityChecks(uint256 productId) external view returns (QualityCheck[] memory) {
        return qualityChecks[productId];
    }
//quality]
//[conditions

    /// @notice Sets the temperatures that a product has to stay within, once
    function setConditions(uint256 productId, int16 minimum, int16 maximum)
        external
        onlyLive(productId)
    {
        require(msg.sender == products[productId].manufacturer, "Not the manufacturer");
        require(!conditions[productId].set, "Conditions already set");
        require(minimum <= maximum, "Invalid conditions");
        conditions[productId] = Conditions(true, minimum, maximum, false, 0);
    }

    /// @notice A sensor reports the temperature of a product
    function reportCondition(uint256 productId, int16 temperature)
        external
        onlyRole(SENSOR_ROLE)
        onlyLive(productId)
    {
        Conditions storage wanted = conditions[productId];
        require(wanted.set, "Conditions not set");
        wanted.lastReportAt = block.timestamp;
        if (temperature < wanted.minimum || temperature > wanted.maximum) {
            wanted.breached = true;
            products[productId].certified = false;
        }
        emit ConditionReported(productId, temperature, wanted.breached);
    }
//conditions]
//[certification

    /// @notice Certify product
    function certifyProduct(uint256 productId, string calldata certification)
        external
        onlyRole(QA_ROLE)
        onlyLive(productId)
    {
//[quality
        uint256 count = qualityChecks[productId].length;
        require(count > 0 && qualityChecks[productId][count - 1].passed, "No passed quality check");
//quality]
//[conditions
        require(!conditions[productId].breached, "Conditions breached");
//conditions]
        certifications[productId].push(certification);
        products[productId].certified = true;
        emit ProductCertified(productId, certification);
    }

    /// @notice Get certifications, also those that a later finding has ended: see
    /// `products(id).certified`
    function getCertifications(uint256 productId) external view returns (string[] memory) {
        return certifications[productId];
    }
//certification]
//[authentic

    /// @notice Whether the tag of the product has signed a challenge
    /// @dev Choose the challenge at random, and have the tag sign it (EIP-191, personal message)
    /// in front of you: an old signature shows nothing
    function isAuthentic(uint256 productId, bytes32 challenge, bytes calldata signature)
        external
        view
        returns (bool)
    {
        bytes32 digest = MessageHashUtils.toEthSignedMessageHash(
            keccak256(abi.encode(block.chainid, address(this), productId, challenge))
        );
        (address signer, ECDSA.RecoverError problem, ) = ECDSA.tryRecover(digest, signature);
        return problem == ECDSA.RecoverError.NoError && signer != address(0) &&
            signer == tagKey[productId];
    }

    /// @notice The holder, the recipient or an inspector reports that a product is not genuine
    function reportCounterfeit(uint256 productId) external onlyLive(productId) {
        require(
            msg.sender == holder[productId] ||
//[custody
            msg.sender == pendingHolder[productId] ||
//custody]
            hasRole(QA_ROLE, msg.sender),
            "Not authorized"
        );
        counterfeitReports[productId]++;
        emit CounterfeitReported(productId, msg.sender);
    }
//authentic]

    /// @notice Recall product. Nothing more can be stated about it
    function recallProduct(uint256 productId, string calldata reason) external onlyLive(productId) {
        require(
            msg.sender == products[productId].manufacturer || hasRole(DEFAULT_ADMIN_ROLE, msg.sender),
            "Not authorized"
        );
        products[productId].status = ProductStatus.Recalled;
        products[productId].certified = false;
        emit ProductRecalled(productId, reason);
    }
}
