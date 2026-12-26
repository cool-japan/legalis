/// @title __NAME__
/// @notice Follows batches of material from their production to their recycling or disposal
/// @dev Trusts what the handlers of the stages report, whom the admin names,
//[verify
/// and what the verifiers do,
//verify]
/// and the admin
contract __NAME__ {
    enum LifecycleStage { Production, Use, Collection, Recycling, Disposal }

    struct Material {
        string materialType;
        /// @dev In kilograms
        uint256 quantity;
        LifecycleStage stage;
        address currentHolder;
        /// @dev Who takes the batch over with the next stage
        address nextHolder;
        /// @dev In kilograms
        uint256 recycled;
//[verify
        bool recyclingVerified;
//verify]
    }

    address public immutable admin;
    /// @notice Who may bring a batch into a stage
    mapping(LifecycleStage => mapping(address => bool)) public isHandler;
    mapping(uint256 => Material) public materials;
    uint256 public materialCount;
    uint256 public totalQuantity;
    uint256 public totalRecycled;
//[types
    /// @notice Kilograms per type of material, by the hash of its name
    mapping(bytes32 typeHash => uint256) public quantityOf;
    mapping(bytes32 typeHash => uint256) public recycledOf;
//types]
//[verify
    mapping(address => bool) public isVerifier;
//verify]
//[history

    struct StageEntry {
        LifecycleStage stage;
        uint256 timestamp;
    }

    mapping(uint256 materialId => StageEntry[]) private stageHistory;
//history]
//[chain

    struct Custody {
        address holder;
        uint256 since;
    }

    mapping(uint256 materialId => Custody[]) private custody;
//chain]

    event HandlerSet(LifecycleStage indexed stage, address indexed account, bool allowed);
//[verify
    event VerifierSet(address indexed account, bool allowed);
//verify]
    event MaterialRegistered(uint256 indexed materialId, address indexed producer, string materialType, uint256 quantity);
    event HandoverOffered(uint256 indexed materialId, address indexed to);
    event StageUpdated(uint256 indexed materialId, LifecycleStage newStage, address indexed holder);
    event MaterialRecycled(uint256 indexed materialId, uint256 quantity);

    modifier onlyAdmin() {
        require(msg.sender == admin, "Not authorized");
        _;
    }

    constructor() {
        admin = msg.sender;
    }

    /// @notice Let an account bring batches into a stage, or stop it
    function setHandler(LifecycleStage stage, address account, bool allowed) external onlyAdmin {
        isHandler[stage][account] = allowed;
        emit HandlerSet(stage, account, allowed);
    }

//[verify
    function setVerifier(address account, bool allowed) external onlyAdmin {
        isVerifier[account] = allowed;
        emit VerifierSet(account, allowed);
    }

//verify]
    /// @notice Register a new batch of material as its producer
    /// @param quantity In kilograms
    function registerMaterial(string calldata materialType, uint256 quantity) external returns (uint256 materialId) {
        require(isHandler[LifecycleStage.Production][msg.sender], "Not a handler of the stage");
        require(bytes(materialType).length > 0, "Material required");
        require(quantity > 0 && quantity <= type(uint128).max, "Invalid quantity");
        materialId = materialCount++;
        Material storage material = materials[materialId];
        material.materialType = materialType;
        material.quantity = quantity;
        material.currentHolder = msg.sender;
        totalQuantity += quantity;
//[types
        quantityOf[keccak256(bytes(materialType))] += quantity;
//types]
        emit MaterialRegistered(materialId, msg.sender, materialType, quantity);
//[record
        _record(materialId);
//record]
    }

    /// @notice Name who takes a batch of the caller over with its next stage
    function offerHandover(uint256 materialId, address to) external {
        require(materials[materialId].currentHolder == msg.sender, "Not the holder");
        materials[materialId].nextHolder = to;
        emit HandoverOffered(materialId, to);
    }

    /// @notice Bring a batch into its next stage. The caller holds it, or takes it over from the
    /// holder, who has offered it.
    function updateStage(uint256 materialId, LifecycleStage newStage) external {
        require(materialId < materialCount, "No such material");
        Material storage material = materials[materialId];
        require(
            msg.sender == material.currentHolder || msg.sender == material.nextHolder, "Not handed over"
        );
        require(isHandler[newStage][msg.sender], "Not a handler of the stage");
        require(_follows(material.stage, newStage), "Not the next stage");
        material.stage = newStage;
        material.currentHolder = msg.sender;
        material.nextHolder = address(0);
        emit StageUpdated(materialId, newStage, msg.sender);
//[record
        _record(materialId);
//record]
//[!verify
        if (newStage == LifecycleStage.Recycling) {
            _countRecycled(materialId, material.quantity);
        }
//!verify]
    }

//[verify
    /// @notice State how much of a batch was recycled. It counts from then on.
    /// @param quantity In kilograms
    function verifyRecycling(uint256 materialId, uint256 quantity) external {
        Material storage material = materials[materialId];
        require(isVerifier[msg.sender], "Not a verifier");
        require(msg.sender != material.currentHolder, "Own material");
        require(material.stage == LifecycleStage.Recycling, "Not in recycling");
        require(!material.recyclingVerified, "Already verified");
        require(quantity <= material.quantity, "More than there is");
        material.recyclingVerified = true;
        _countRecycled(materialId, quantity);
    }

//verify]
    /// @notice Which part of all registered material was recycled, in percent of the weight
    function getRecyclingRate() external view returns (uint256) {
        if (totalQuantity == 0) return 0;
        return (totalRecycled * 100) / totalQuantity;
    }
//[types

    /// @notice Which part of a type of material was recycled, in percent of the weight
    function getRecyclingRateOf(string calldata materialType) external view returns (uint256) {
        bytes32 typeHash = keccak256(bytes(materialType));
        if (quantityOf[typeHash] == 0) return 0;
        return (recycledOf[typeHash] * 100) / quantityOf[typeHash];
    }
//types]
//[history

    /// @notice The stages of a batch with their times
    function getStageHistory(uint256 materialId) external view returns (StageEntry[] memory) {
        return stageHistory[materialId];
    }
//history]
//[chain

    /// @notice Who has held a batch, and from when on
    function getCustody(uint256 materialId) external view returns (Custody[] memory) {
        return custody[materialId];
    }
//chain]

    /// @dev Production, use, collection, then recycling or disposal. What is used may be disposed
    /// of at once. Recycling and disposal are the end: what comes out of recycling is a new batch.
    function _follows(LifecycleStage from, LifecycleStage to) private pure returns (bool) {
        if (from == LifecycleStage.Production) return to == LifecycleStage.Use;
        if (from == LifecycleStage.Use) return to == LifecycleStage.Collection || to == LifecycleStage.Disposal;
        if (from == LifecycleStage.Collection) return to == LifecycleStage.Recycling || to == LifecycleStage.Disposal;
        return false;
    }

    function _countRecycled(uint256 materialId, uint256 quantity) private {
        Material storage material = materials[materialId];
        material.recycled = quantity;
        totalRecycled += quantity;
//[types
        recycledOf[keccak256(bytes(material.materialType))] += quantity;
//types]
        emit MaterialRecycled(materialId, quantity);
    }
//[record

    /// @dev Notes the present stage and holder
    function _record(uint256 materialId) private {
//[history
        stageHistory[materialId].push(StageEntry(materials[materialId].stage, block.timestamp));
//history]
//[chain
        Custody[] storage list = custody[materialId];
        address holder = materials[materialId].currentHolder;
        if (list.length == 0 || list[list.length - 1].holder != holder) {
            list.push(Custody(holder, block.timestamp));
        }
//chain]
    }
//record]
}
