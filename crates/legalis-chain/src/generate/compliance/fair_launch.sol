import {ERC20} from "@openzeppelin/contracts/token/ERC20/ERC20.sol";
import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";
import {ReentrancyGuard} from "@openzeppelin/contracts/utils/ReentrancyGuard.sol";

/// @title FairLaunchToken
/// @notice A token that is sold once, to everybody at the same price
/// @dev SALE_SUPPLY tokens are shared among the contributors by what they gave.
//[premine
/// The tokens of the team exist from the start, in this contract, and vest after the sale.
//premine]
//[!premine
/// No pre-mine: the tokens of the team are created only as they vest after the sale.
//!premine]
contract FairLaunchToken is ERC20, Ownable, ReentrancyGuard {
    /// @notice Length of the sale in blocks
    uint256 public constant SALE_DURATION = __DURATION__;
    uint256 public constant SALE_SUPPLY = 1_000_000 * 10 ** 18;
    /// @notice Least contribution in wei
    uint256 public constant MIN_CONTRIBUTION = __MINIMUM__;
    /// @notice Most that an address can contribute in all, in wei; 0 for no limit. Somebody
    /// with several addresses can give more
    uint256 public constant MAX_CONTRIBUTION = __MAXIMUM__;
    uint256 public constant TEAM_VESTING_MONTHS = __MONTHS__;
    /// @notice Length of a month of vesting
    uint256 public constant MONTH = 30 days;
    /// @notice A contribution needs a gas price of at most twice the base fee, except from the
    /// whitelist: no advantage for who pays more to be first
    bool public constant antiBotEnabled = __ANTI_BOT__;

    /// @notice Who gets the tokens of the team, and how many
    address public immutable teamWallet;
    uint256 public immutable teamAllocation;
    uint256 public teamVested;

    uint256 public saleStartBlock;
    uint256 public saleEndBlock;
    /// @notice When the sale was closed: the vesting starts then
    uint256 public closedAt;
    uint256 public totalRaised;

    mapping(address => uint256) public contributions;
    mapping(address => bool) public whitelist;

    event SaleStarted(uint256 startBlock, uint256 endBlock);
    event SaleClosed(uint256 totalRaised);
    event ContributionMade(address indexed contributor, uint256 amount);
    event TokensClaimed(address indexed contributor, uint256 amount);
    event TeamTokensVested(address indexed recipient, uint256 amount);
    event FundsWithdrawn(uint256 amount);

    /// @param teamTokens Tokens of the team, in the smallest unit, at most SALE_SUPPLY
    constructor(address team, uint256 teamTokens)
        ERC20("FairLaunchToken", "FLT")
        Ownable(msg.sender)
    {
        require(team != address(0) || teamTokens == 0, "Invalid team");
        require(teamTokens <= SALE_SUPPLY, "Allocation above the sale");
        teamWallet = team;
        teamAllocation = teamTokens;
//[premine
        _mint(address(this), teamTokens);
//premine]
    }

    /// @notice Start the sale. There is one only
    function startSale() external onlyOwner {
        require(saleStartBlock == 0, "Sale was started");
        saleStartBlock = block.number;
        saleEndBlock = block.number + SALE_DURATION;
        emit SaleStarted(saleStartBlock, saleEndBlock);
    }

    function saleActive() public view returns (bool) {
        return saleStartBlock != 0 && closedAt == 0 && block.number <= saleEndBlock;
    }

    /// @notice Contribute to the sale
    function contribute() external payable nonReentrant {
        require(saleActive(), "Sale not active");
        require(msg.value >= MIN_CONTRIBUTION && msg.value > 0, "Below minimum contribution");
        if (antiBotEnabled) {
            require(
                whitelist[msg.sender] || tx.gasprice <= block.basefee * 2,
                "Anti-bot protection"
            );
        }
        contributions[msg.sender] += msg.value;
        require(
            MAX_CONTRIBUTION == 0 || contributions[msg.sender] <= MAX_CONTRIBUTION,
            "Exceeds maximum contribution"
        );
        totalRaised += msg.value;
        emit ContributionMade(msg.sender, msg.value);
    }

    /// @notice Closes the sale when its time is over
    function closeSale() external {
        require(saleStartBlock != 0 && closedAt == 0, "No sale to close");
        require(block.number > saleEndBlock, "Sale still active");
        _close();
    }

    /// @notice End sale early (emergency). Who has contributed gets a share all the same
    function endSale() external onlyOwner {
        require(saleActive(), "Sale not active");
        saleEndBlock = block.number;
        _close();
    }

    /// @notice Claim tokens after the sale was closed
    function claimTokens() external nonReentrant {
        require(closedAt != 0, "Sale not closed");
        uint256 contribution = contributions[msg.sender];
        require(contribution > 0, "No contribution");
        contributions[msg.sender] = 0;
        uint256 tokenAmount = (contribution * SALE_SUPPLY) / totalRaised;
        _mint(msg.sender, tokenAmount);
        emit TokensClaimed(msg.sender, tokenAmount);
    }

    /// @notice Tokens of the team that have vested: a part for every full month since the sale
    function vestedTeamTokens() public view returns (uint256) {
        if (closedAt == 0) return 0;
        uint256 months = (block.timestamp - closedAt) / MONTH;
        if (months >= TEAM_VESTING_MONTHS) return teamAllocation;
        return (teamAllocation * months) / TEAM_VESTING_MONTHS;
    }

    /// @notice Hand out the tokens of the team that have vested. Anybody may call this
    function vestTeamTokens() external {
        uint256 amount = vestedTeamTokens() - teamVested;
        require(amount > 0, "Nothing vested");
        teamVested += amount;
//[premine
        _transfer(address(this), teamWallet, amount);
//premine]
//[!premine
        _mint(teamWallet, amount);
//!premine]
        emit TeamTokensVested(teamWallet, amount);
    }

    /// @notice Add to whitelist (for anti-bot)
    function addToWhitelist(address[] calldata addresses) external onlyOwner {
        for (uint256 i = 0; i < addresses.length; i++) {
            whitelist[addresses[i]] = true;
        }
    }

    /// @notice Withdraw raised funds after the sale was closed
    function withdrawFunds() external onlyOwner nonReentrant {
        require(closedAt != 0, "Sale not closed");
        uint256 amount = address(this).balance;
        (bool success, ) = msg.sender.call{value: amount}("");
        require(success, "Withdrawal failed");
        emit FundsWithdrawn(amount);
    }

    function _close() private {
        closedAt = block.timestamp;
        emit SaleClosed(totalRaised);
    }
}
