import {ERC20} from "@openzeppelin/contracts/token/ERC20/ERC20.sol";
//[burnable
import {ERC20Burnable} from "@openzeppelin/contracts/token/ERC20/extensions/ERC20Burnable.sol";
//burnable]
//[pausable
import {ERC20Pausable} from "@openzeppelin/contracts/token/ERC20/extensions/ERC20Pausable.sol";
//pausable]
//[owned
import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";
//owned]
//[mintable
import {AccessControl} from "@openzeppelin/contracts/access/AccessControl.sol";
//mintable]
//[snapshot
import {Checkpoints} from "@openzeppelin/contracts/utils/structs/Checkpoints.sol";
import {SafeCast} from "@openzeppelin/contracts/utils/math/SafeCast.sol";
//snapshot]

/// @title __NAME__
/// @notice ERC-20 token
contract __NAME__ is __BASES__ {
//[mintable
    bytes32 public constant MINTER_ROLE = keccak256("MINTER_ROLE");

//mintable]
//[snapshot
    using Checkpoints for Checkpoints.Trace208;

    /// @notice The number of the last snapshot, 0 before the first
    uint48 public currentSnapshotId;
    /// @dev What a balance was changed to, under the number of the last snapshot before that
    mapping(address => Checkpoints.Trace208) private _balances208;
    Checkpoints.Trace208 private _supply208;

    event Snapshot(uint256 id);

//snapshot]
    constructor() __ARGUMENTS__ {
//[mintable
        _grantRole(DEFAULT_ADMIN_ROLE, msg.sender);
        _grantRole(MINTER_ROLE, msg.sender);
//mintable]
//[supply
        _mint(msg.sender, __SUPPLY__ * 10 ** decimals());
//supply]
    }
//[mintable

    function mint(address to, uint256 amount) external onlyRole(MINTER_ROLE) {
        _mint(to, amount);
    }
//mintable]
//[pausable

    function pause() external onlyOwner {
        _pause();
    }

    function unpause() external onlyOwner {
        _unpause();
    }
//pausable]
//[snapshot

    /// @notice Notes all balances as they are now
    function snapshot() external onlyOwner returns (uint256) {
        currentSnapshotId++;
        emit Snapshot(currentSnapshotId);
        return currentSnapshotId;
    }

    /// @notice The balance of an account at a snapshot
    function balanceOfAt(address account, uint256 id) external view returns (uint256) {
        return _at(_balances208[account], id);
    }

    /// @notice The supply at a snapshot
    function totalSupplyAt(uint256 id) external view returns (uint256) {
        return _at(_supply208, id);
    }

    function _at(Checkpoints.Trace208 storage trace, uint256 id) private view returns (uint256) {
        require(id > 0 && id <= currentSnapshotId, "No such snapshot");
        return trace.upperLookup(uint48(id - 1));
    }

    function _note(address account) private {
        _balances208[account].push(currentSnapshotId, SafeCast.toUint208(balanceOf(account)));
    }
//snapshot]
//[update

    function _update(address from, address to, uint256 value) internal override__OVERRIDES__ {
        super._update(from, to, value);
//[snapshot
        if (from == address(0) || to == address(0)) {
            _supply208.push(currentSnapshotId, SafeCast.toUint208(totalSupply()));
        }
        if (from != address(0)) _note(from);
        if (to != address(0)) _note(to);
//snapshot]
    }
//update]
}
