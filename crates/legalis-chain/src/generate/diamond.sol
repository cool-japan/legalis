import "./DiamondStorage.sol";

/// @title Diamond
/// @notice A proxy that hands each function to the facet the owner chose for it (EIP-2535)
/// @dev The facets run in the storage of this contract, so a facet can do anything here
contract Diamond {
    enum FacetCutAction { Add, Replace, Remove }

    struct FacetCut {
        address facetAddress;
        FacetCutAction action;
        bytes4[] functionSelectors;
    }

    struct Facet {
        address facetAddress;
        bytes4[] functionSelectors;
    }

    event DiamondCut(FacetCut[] _diamondCut, address _init, bytes _calldata);
    event OwnershipTransferred(address indexed previousOwner, address indexed newOwner);

    /// @param contractOwner Who may change the facets, and record eligibility through them
    /// @param cuts The first facets, each with the selectors of its functions
    constructor(address contractOwner, FacetCut[] memory cuts) payable {
        require(contractOwner != address(0), "Invalid owner");
        DiamondStorage.diamondStorage().owner = contractOwner;
        emit OwnershipTransferred(address(0), contractOwner);

        // The functions of this contract are immutable: no facet can shadow them.
        bytes4[] memory own = new bytes4[](8);
        own[0] = Diamond.diamondCut.selector;
        own[1] = Diamond.facets.selector;
        own[2] = Diamond.facetFunctionSelectors.selector;
        own[3] = Diamond.facetAddresses.selector;
        own[4] = Diamond.facetAddress.selector;
        own[5] = Diamond.supportsInterface.selector;
        own[6] = Diamond.owner.selector;
        own[7] = Diamond.transferOwnership.selector;
        FacetCut[] memory first = new FacetCut[](1);
        first[0] = FacetCut(address(this), FacetCutAction.Add, own);
        for (uint256 i = 0; i < own.length; i++) {
            _add(address(this), own[i]);
        }
        emit DiamondCut(first, address(0), "");
        _cut(cuts, address(0), "");
    }

    /// @notice Add, replace or remove functions, and optionally run `_calldata` on `_init`
    /// @dev `_init` runs in the storage of this contract
    function diamondCut(FacetCut[] memory _diamondCut, address _init, bytes memory _calldata) external {
        require(msg.sender == DiamondStorage.diamondStorage().owner, "Only owner");
        _cut(_diamondCut, _init, _calldata);
    }

    function owner() external view returns (address) {
        return DiamondStorage.diamondStorage().owner;
    }

    /// @notice Hand the diamond to another owner, or to nobody with the zero address
    function transferOwnership(address newOwner) external {
        DiamondStorage.Storage storage ds = DiamondStorage.diamondStorage();
        require(msg.sender == ds.owner, "Only owner");
        emit OwnershipTransferred(ds.owner, newOwner);
        ds.owner = newOwner;
    }

    /// @notice Every facet with its selectors
    function facets() external view returns (Facet[] memory all) {
        address[] memory addresses = _addresses();
        all = new Facet[](addresses.length);
        for (uint256 i = 0; i < addresses.length; i++) {
            all[i] = Facet(addresses[i], _selectors(addresses[i]));
        }
    }

    /// @notice The selectors that a facet answers
    function facetFunctionSelectors(address _facet) external view returns (bytes4[] memory) {
        return _selectors(_facet);
    }

    /// @notice The address of every facet, this contract included
    function facetAddresses() external view returns (address[] memory) {
        return _addresses();
    }

    function _selectors(address _facet) private view returns (bytes4[] memory found) {
        DiamondStorage.Storage storage ds = DiamondStorage.diamondStorage();
        uint256 count = 0;
        bytes4[] memory all = ds.selectors;
        for (uint256 i = 0; i < all.length; i++) {
            if (ds.facets[all[i]] == _facet) {
                all[count++] = all[i];
            }
        }
        found = new bytes4[](count);
        for (uint256 i = 0; i < count; i++) {
            found[i] = all[i];
        }
    }

    function _addresses() private view returns (address[] memory found) {
        DiamondStorage.Storage storage ds = DiamondStorage.diamondStorage();
        uint256 length = ds.selectors.length;
        address[] memory all = new address[](length);
        uint256 count = 0;
        for (uint256 i = 0; i < length; i++) {
            address facet = ds.facets[ds.selectors[i]];
            bool known = false;
            for (uint256 j = 0; j < count && !known; j++) {
                known = all[j] == facet;
            }
            if (!known) {
                all[count++] = facet;
            }
        }
        found = new address[](count);
        for (uint256 i = 0; i < count; i++) {
            found[i] = all[i];
        }
    }

    /// @notice The facet that answers a selector, or the zero address
    function facetAddress(bytes4 _functionSelector) external view returns (address) {
        return DiamondStorage.diamondStorage().facets[_functionSelector];
    }

    /// @notice ERC-165: this function, the cut and the loupe
    function supportsInterface(bytes4 interfaceId) external pure returns (bool) {
        return interfaceId == Diamond.supportsInterface.selector
            || interfaceId == Diamond.diamondCut.selector
            || interfaceId == (Diamond.facets.selector ^ Diamond.facetFunctionSelectors.selector
                ^ Diamond.facetAddresses.selector ^ Diamond.facetAddress.selector);
    }

    fallback() external payable {
        address facet = DiamondStorage.diamondStorage().facets[msg.sig];
        require(facet != address(0), "Unknown function");
        assembly {
            calldatacopy(0, 0, calldatasize())
            let result := delegatecall(gas(), facet, 0, calldatasize(), 0, 0)
            returndatacopy(0, 0, returndatasize())
            switch result
            case 0 { revert(0, returndatasize()) }
            default { return(0, returndatasize()) }
        }
    }

    function _add(address facet, bytes4 selector) private {
        DiamondStorage.Storage storage ds = DiamondStorage.diamondStorage();
        require(ds.facets[selector] == address(0), "Function already there");
        ds.facets[selector] = facet;
        ds.selectors.push(selector);
    }

    function _cut(FacetCut[] memory cuts, address init, bytes memory data) private {
        DiamondStorage.Storage storage ds = DiamondStorage.diamondStorage();
        for (uint256 i = 0; i < cuts.length; i++) {
            address facet = cuts[i].facetAddress;
            FacetCutAction action = cuts[i].action;
            bytes4[] memory chosen = cuts[i].functionSelectors;
            require(chosen.length > 0, "No functions");
            if (action == FacetCutAction.Remove) {
                require(facet == address(0), "A removal names no facet");
            } else {
                require(facet.code.length > 0, "Facet has no code");
            }
            for (uint256 j = 0; j < chosen.length; j++) {
                bytes4 selector = chosen[j];
                if (action == FacetCutAction.Add) {
                    _add(facet, selector);
                    continue;
                }
                address current = ds.facets[selector];
                require(current != address(0), "Unknown function");
                require(current != address(this), "Immutable function");
                if (action == FacetCutAction.Replace) {
                    require(current != facet, "Same facet");
                    ds.facets[selector] = facet;
                } else {
                    delete ds.facets[selector];
                    uint256 last = ds.selectors.length - 1;
                    for (uint256 k = 0; k <= last; k++) {
                        if (ds.selectors[k] == selector) {
                            ds.selectors[k] = ds.selectors[last];
                            ds.selectors.pop();
                            break;
                        }
                    }
                }
            }
        }
        emit DiamondCut(cuts, init, data);
        if (init != address(0)) {
            require(init.code.length > 0, "Initializer has no code");
            (bool success, bytes memory reason) = init.delegatecall(data);
            if (!success) {
                require(reason.length > 0, "Initializer failed");
                assembly { revert(add(reason, 32), mload(reason)) }
            }
        } else {
            require(data.length == 0, "Data without an initializer");
        }
    }
}
