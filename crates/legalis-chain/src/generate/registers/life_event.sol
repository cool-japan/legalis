import "@openzeppelin/contracts/token/ERC20/IERC20.sol";
import "@openzeppelin/contracts/token/ERC20/utils/SafeERC20.sol";
import "@openzeppelin/contracts/utils/ReentrancyGuard.sol";

/// @title __NAME__
/// @notice Carries out what a person has planned for a life event (__KIND__)
/// @dev The person puts the assets into the contract with the plan. An event is recorded, then
//[attested
/// confirmed by enough attestors, and then the whole plan is carried out, once.
/// Trusts: the admin, who names the attestors, and as many attestors as have to confirm.
//attested]
//[!attested
/// confirmed by the admin, and then the whole plan is carried out, once. Trusts: the admin.
//!attested]
contract __NAME__ is ReentrancyGuard {
    using SafeERC20 for IERC20;

    enum ActionKind { TransferEther, TransferToken, GrantRight, RevokeRight }

    struct Action {
        ActionKind kind;
        address beneficiary;
        /// @dev For a transfer of tokens
        address token;
        /// @dev For a transfer
        uint256 amount;
        /// @dev For a right
        bytes32 right;
    }

    struct LifeEvent {
        address subject;
        bytes32 eventHash;
        uint256 timestamp;
        uint256 plan;
        bool verified;
        bool executed;
    }

    uint256 public constant MAX_ACTIONS = 20;
    address public immutable admin;
    mapping(uint256 => LifeEvent) public events;
    uint256 public eventCount;
    mapping(address subject => Action[]) private actions;
    /// @notice The number of the present plan of a person
    mapping(address subject => uint256) public planOf;
    /// @notice Whether an event is confirmed and its plan can change no more
    mapping(address subject => bool) public locked;
    /// @notice Whether a person has given somebody a right
    mapping(address subject => mapping(bytes32 right => mapping(address holder => bool))) public hasRight;
    /// @notice What `withdraw` pays out; the zero address stands for ether
    mapping(address account => mapping(address token => uint256)) public credits;
//[attested

    /// @notice Attestors that have to confirm an event
    uint256 public constant MIN_ATTESTATIONS = __MINIMUM__;
    uint256 public constant MAX_ATTESTORS = 64;
    mapping(address => bool) public trustedAttestors;
    mapping(uint256 eventId => address[]) private attestors;
    mapping(uint256 eventId => mapping(address => bool)) public hasAttested;

    event AttestorSet(address indexed attestor, bool trusted);
    event AttestationAdded(uint256 indexed eventId, address indexed attestor);
//attested]

    event ActionPlanned(address indexed subject, ActionKind kind, address indexed beneficiary);
    event PlanCancelled(address indexed subject);
    event LifeEventRecorded(uint256 indexed eventId, address indexed subject, bytes32 eventHash);
    event EventVerified(uint256 indexed eventId);
    event ActionTriggered(uint256 indexed eventId, ActionKind kind, address indexed beneficiary);
    event Withdrawn(address indexed account, address indexed token, uint256 amount);

    modifier onlyAdmin() {
        require(msg.sender == admin, "Not authorized");
        _;
    }

    constructor() {
        admin = msg.sender;
    }

    /// @notice Add an action to the plan of the caller, with the assets for it
    function planAction(Action calldata action) external payable nonReentrant {
        require(!locked[msg.sender], "Event already verified");
        require(action.beneficiary != address(0), "Invalid beneficiary");
        require(actions[msg.sender].length < MAX_ACTIONS, "Too many actions");
        if (action.kind == ActionKind.TransferEther) {
            require(action.amount > 0 && msg.value == action.amount, "Send the amount");
        } else {
            require(msg.value == 0, "No ether needed");
        }
        actions[msg.sender].push(action);
        emit ActionPlanned(msg.sender, action.kind, action.beneficiary);
        if (action.kind == ActionKind.TransferToken) {
            require(action.amount > 0, "Invalid amount");
            IERC20 token = IERC20(action.token);
            uint256 held = token.balanceOf(address(this));
            token.safeTransferFrom(msg.sender, address(this), action.amount);
            require(token.balanceOf(address(this)) == held + action.amount, "The token kept a part");
        }
    }

    /// @notice Give up the plan of the caller, who can withdraw the assets then
    function cancelPlan() external {
        require(!locked[msg.sender], "Event already verified");
        Action[] storage planned = actions[msg.sender];
        for (uint256 i = 0; i < planned.length; i++) {
            if (planned[i].kind == ActionKind.TransferEther) {
                credits[msg.sender][address(0)] += planned[i].amount;
            } else if (planned[i].kind == ActionKind.TransferToken) {
                credits[msg.sender][planned[i].token] += planned[i].amount;
            }
        }
        delete actions[msg.sender];
        planOf[msg.sender] += 1;
        emit PlanCancelled(msg.sender);
    }

    function getPlan(address subject) external view returns (Action[] memory) {
        return actions[subject];
    }

//[attested
    /// @notice Name an attestor, or remove one, whose attestations count no more then
    function setAttestor(address attestor, bool trusted) external onlyAdmin {
        trustedAttestors[attestor] = trusted;
        emit AttestorSet(attestor, trusted);
    }

//attested]
    /// @notice Record that an event has happened
    /// @param eventHash Hash of the document about it
    function recordLifeEvent(address subject, bytes32 eventHash) external returns (uint256 eventId) {
//[attested
        require(
            msg.sender == admin || msg.sender == subject || trustedAttestors[msg.sender], "Not authorized"
        );
//attested]
//[!attested
        require(msg.sender == admin || msg.sender == subject, "Not authorized");
//!attested]
        require(eventHash != bytes32(0), "Document required");
        require(actions[subject].length > 0, "Nothing planned");
        eventId = eventCount++;
        events[eventId] = LifeEvent(subject, eventHash, block.timestamp, planOf[subject], false, false);
        emit LifeEventRecorded(eventId, subject, eventHash);
    }

//[attested
    /// @notice Confirm an event as an attestor
    function attestEvent(uint256 eventId) external {
        require(trustedAttestors[msg.sender], "Not a trusted attestor");
        require(!hasAttested[eventId][msg.sender], "Already attested");
        require(msg.sender != events[eventId].subject, "Own event");
        require(attestors[eventId].length < MAX_ATTESTORS, "Too many attestations");
        _checkPending(eventId);
        hasAttested[eventId][msg.sender] = true;
        attestors[eventId].push(msg.sender);
        emit AttestationAdded(eventId, msg.sender);
        if (attestations(eventId) >= MIN_ATTESTATIONS) {
            _verify(eventId);
        }
    }

    /// @notice How many of the present attestors have confirmed an event
    function attestations(uint256 eventId) public view returns (uint256 count) {
        for (uint256 i = 0; i < attestors[eventId].length; i++) {
            if (trustedAttestors[attestors[eventId][i]]) count++;
        }
    }

//attested]
//[!attested
    /// @notice Confirm an event
    function verifyEvent(uint256 eventId) external onlyAdmin {
        _checkPending(eventId);
        _verify(eventId);
    }

//!attested]
//[!auto
    /// @notice Carry out the plan after its event was verified. Anybody may do it.
    function triggerAction(uint256 eventId) external {
        require(events[eventId].verified, "Event not verified");
        require(!events[eventId].executed, "Already executed");
        _executeAction(eventId);
    }

//!auto]
    /// @notice Pay out what the caller is credited with
    /// @param token The token, or the zero address for ether
    function withdraw(address token) external nonReentrant {
        uint256 amount = credits[msg.sender][token];
        require(amount > 0, "Nothing to withdraw");
        credits[msg.sender][token] = 0;
        emit Withdrawn(msg.sender, token, amount);
        if (token == address(0)) {
            (bool sent, ) = msg.sender.call{value: amount}("");
            require(sent, "Transfer failed");
        } else {
            IERC20(token).safeTransfer(msg.sender, amount);
        }
    }

    function _checkPending(uint256 eventId) private view {
        LifeEvent storage lifeEvent = events[eventId];
        require(eventId < eventCount, "Event not found");
        require(!lifeEvent.verified, "Already verified");
        require(lifeEvent.plan == planOf[lifeEvent.subject], "The plan has changed");
        require(!locked[lifeEvent.subject], "Another event is verified");
    }

    function _verify(uint256 eventId) private {
        events[eventId].verified = true;
        locked[events[eventId].subject] = true;
        emit EventVerified(eventId);
//[auto
        _executeAction(eventId);
//auto]
    }

    /// @dev Transfers are credited, so that no recipient can stop the others
    function _executeAction(uint256 eventId) private {
        events[eventId].executed = true;
        address subject = events[eventId].subject;
        Action[] memory planned = actions[subject];
        delete actions[subject];
        planOf[subject] += 1;
        locked[subject] = false;
        for (uint256 i = 0; i < planned.length; i++) {
            Action memory action = planned[i];
            if (action.kind == ActionKind.TransferEther) {
                credits[action.beneficiary][address(0)] += action.amount;
            } else if (action.kind == ActionKind.TransferToken) {
                credits[action.beneficiary][action.token] += action.amount;
            } else if (action.kind == ActionKind.GrantRight) {
                hasRight[subject][action.right][action.beneficiary] = true;
            } else {
                hasRight[subject][action.right][action.beneficiary] = false;
            }
            emit ActionTriggered(eventId, action.kind, action.beneficiary);
        }
    }
}
