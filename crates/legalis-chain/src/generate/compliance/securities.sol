import {ERC20} from "@openzeppelin/contracts/token/ERC20/ERC20.sol";
import {AccessControl} from "@openzeppelin/contracts/access/AccessControl.sol";
import {Pausable} from "@openzeppelin/contracts/utils/Pausable.sol";

/// @title SecCompliantToken
/// @notice A security whose issue and transfers are restricted
/// @dev The restrictions follow the exemptions of US law from registration: Rule 506(c) of
/// Regulation D with the holding period of Rule 144, Regulation S, and Regulation A. Who is
/// accredited or offshore is what the compliance officer states, and whether an offering
/// meets an exemption is for a lawyer to say: limits on the size of an offering, on the
/// investment of a person, and filings are not in here.
contract SecCompliantToken is ERC20, AccessControl, Pausable {
    bytes32 public constant COMPLIANCE_OFFICER_ROLE = keccak256("COMPLIANCE_OFFICER");
    bytes32 public constant TRANSFER_AGENT_ROLE = keccak256("TRANSFER_AGENT");

    /// @notice Under what tokens are issued
    enum Exemption { Registered, RegulationD, RegulationS, RegulationAPlus }

    /// @notice Investors that a US offering without registration may go to
    mapping(address => bool) public accreditedInvestors;
    /// @notice Persons outside of the United States
    mapping(address => bool) public offshoreInvestors;
    /// @notice Other accounts that may get tokens, such as a trading system
    mapping(address => bool) public whitelistedAddresses;
    /// @notice Until when an account may not pass its tokens on
    mapping(address => uint256) public lockupExpiry;

    bool public constant regulationDEnabled = __REGULATION_D__;
    bool public constant regulationSEnabled = __REGULATION_S__;
    bool public constant regulationAPlusEnabled = __REGULATION_A__;
    bool public constant accreditedCheckRequired = __ACCREDITED__;
    bool public constant transferRestrictionsEnabled = __RESTRICTED__;

    /// @notice Holding period of tokens issued under Regulation D or S
    uint256 public constant LOCKUP_PERIOD = __LOCKUP__ days;

    event InvestorAccredited(address indexed investor);
    event InvestorRevoked(address indexed investor);
    event OffshoreInvestorSet(address indexed investor, bool status);
    event AddressWhitelisted(address indexed account, bool status);
    event TransferRestrictionUpdated(address indexed account, uint256 expiryTime);
    event Issued(address indexed to, uint256 amount, Exemption exemption);

    constructor() ERC20("SecCompliantToken", "SCT") {
        _grantRole(DEFAULT_ADMIN_ROLE, msg.sender);
        _grantRole(COMPLIANCE_OFFICER_ROLE, msg.sender);
        _grantRole(TRANSFER_AGENT_ROLE, msg.sender);
    }

    /// @notice Add accredited investor
    function addAccreditedInvestor(address investor) external onlyRole(COMPLIANCE_OFFICER_ROLE) {
        accreditedInvestors[investor] = true;
        emit InvestorAccredited(investor);
    }

    /// @notice Remove accredited investor status
    function revokeAccreditedInvestor(address investor) external onlyRole(COMPLIANCE_OFFICER_ROLE) {
        accreditedInvestors[investor] = false;
        emit InvestorRevoked(investor);
    }

    function setOffshoreInvestor(address investor, bool status)
        external
        onlyRole(COMPLIANCE_OFFICER_ROLE)
    {
        offshoreInvestors[investor] = status;
        emit OffshoreInvestorSet(investor, status);
    }

    /// @notice Whitelist address for transfers
    function whitelistAddress(address account, bool status)
        external
        onlyRole(COMPLIANCE_OFFICER_ROLE)
    {
        whitelistedAddresses[account] = status;
        emit AddressWhitelisted(account, status);
    }

    /// @notice Lock the tokens of an account for longer. A lock is never shortened
    function setLockup(address account, uint256 lockupDays) external onlyRole(TRANSFER_AGENT_ROLE) {
        require(transferRestrictionsEnabled, "Transfer restrictions not enabled");
        uint256 expiry = block.timestamp + lockupDays * 1 days;
        require(expiry > lockupExpiry[account], "Lock is longer already");
        _lock(account, expiry);
    }

    /// @notice Check if transfer is compliant
    function isTransferCompliant(address from, address to, uint256 /*amount*/)
        public
        view
        returns (bool, string memory)
    {
        if (paused()) {
            return (false, "Contract paused");
        }
        if (transferRestrictionsEnabled && lockupExpiry[from] > block.timestamp) {
            return (false, "Tokens locked");
        }
        if (accreditedCheckRequired && !accreditedInvestors[to] && !whitelistedAddresses[to]) {
            return (false, "Recipient not accredited");
        }
        return (true, "");
    }

    /// @dev Every transfer between accounts has to be compliant
    function _update(address from, address to, uint256 amount) internal override {
        if (from != address(0) && to != address(0)) {
            (bool compliant, string memory reason) = isTransferCompliant(from, to, amount);
            require(compliant, reason);
        }
        super._update(from, to, amount);
    }

    /// @notice Emergency pause
    function pause() external onlyRole(DEFAULT_ADMIN_ROLE) {
        _pause();
    }

    /// @notice Unpause
    function unpause() external onlyRole(DEFAULT_ADMIN_ROLE) {
        _unpause();
    }

    /// @notice Issue tokens under one of the exemptions of this offering, or as registered
    /// securities where it has none
    /// @dev Tokens under Regulation D or S lock all tokens of the account for LOCKUP_PERIOD
    function issue(address to, uint256 amount, Exemption exemption)
        external
        whenNotPaused
        onlyRole(DEFAULT_ADMIN_ROLE)
    {
        if (exemption == Exemption.RegulationD) {
            require(regulationDEnabled, "Exemption not enabled");
            require(accreditedInvestors[to], "Recipient not accredited");
        } else if (exemption == Exemption.RegulationS) {
            require(regulationSEnabled, "Exemption not enabled");
            require(offshoreInvestors[to], "Recipient not offshore");
        } else if (exemption == Exemption.RegulationAPlus) {
            require(regulationAPlusEnabled, "Exemption not enabled");
        } else {
            require(
                !regulationDEnabled && !regulationSEnabled && !regulationAPlusEnabled,
                "Exemption required"
            );
        }
        if (exemption == Exemption.RegulationD || exemption == Exemption.RegulationS) {
            uint256 expiry = block.timestamp + LOCKUP_PERIOD;
            if (expiry > lockupExpiry[to]) _lock(to, expiry);
        }
        _mint(to, amount);
        emit Issued(to, amount, exemption);
    }

    function _lock(address account, uint256 expiry) private {
        lockupExpiry[account] = expiry;
        emit TransferRestrictionUpdated(account, expiry);
    }
}
