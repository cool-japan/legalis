// SPDX-License-Identifier: Apache-2.0
pragma solidity ^0.8.24;

// What the reviewed contracts do, for Foundry. `lifecycle_evm.json` tells how to run it and
// which sources it ran on. The contracts are those of `tests/golden/contracts`, each as
// `src/<name>.sol`.

import {Test} from "forge-std/Test.sol";
import {ERC20} from "@openzeppelin/contracts/token/ERC20/ERC20.sol";
import {IERC20Metadata} from "@openzeppelin/contracts/token/ERC20/extensions/IERC20Metadata.sol";
import {ERC721} from "@openzeppelin/contracts/token/ERC721/ERC721.sol";
import {Sample as Commodity} from "../src/asset_commodity.sol";
import {Sample as Estate} from "../src/asset_real_estate.sol";
import {Sample as Fraction} from "../src/asset_fraction.sol";
import {Sample as Ip} from "../src/asset_ip.sol";
import {Sample as Revenue} from "../src/asset_revenue.sol";
import {Sample as Pause} from "../src/evolve_pause.sol";
import {Sample as Rollout} from "../src/evolve_rollout.sol";
import {Sample as Healing} from "../src/auto_healing.sol";
import {Sample as Escrow} from "../src/template_escrow.sol";
import {Sample as Library} from "../src/shared_library.sol";
import {KycAmlCompliance as Kyc} from "../src/compliance_kyc.sol";
import {SampleCrossChainToken as Coin} from "../src/cross_chain_token.sol";
import {SampleCrossChainNFT as Art} from "../src/cross_chain_nft.sol";
import {SampleUnifiedLiquidity as Pool} from "../src/cross_chain_pool.sol";
import {SampleLayerZero as Letters, Origin, ILayerZeroEndpoint} from "../src/cross_chain_layerzero.sol";
import {SampleAxelar as Calls} from "../src/cross_chain_axelar.sol";

address constant FIRST = 0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed;
address constant SECOND = 0xfB6916095ca1df60bB79Ce92cE3Ea74c37c5d359;

contract Feed {
    int256 public answer;
    uint256 public updatedAt;
    uint8 public decimals;

    function set(int256 a, uint256 at, uint8 d) external {
        (answer, updatedAt, decimals) = (a, at, d);
    }

    function latestRoundData() external view returns (uint80, int256, uint256, uint256, uint80) {
        return (1, answer, updatedAt, updatedAt, 1);
    }
}

contract Token is ERC20("Token", "T") {
    function give(address to, uint256 amount) external {
        _mint(to, amount);
    }
}

contract Collection is ERC721("Collection", "C") {
    function give(address to, uint256 id) external {
        _mint(to, id);
    }
}

contract User {
    uint256[] private _list;

    function push(uint256 value) external {
        _list.push(value);
    }

    function get(uint256 at) external view returns (uint256) {
        return Library.safeGet(_list, at);
    }

    function grow(uint256 principal, uint256 rate, uint256 periods) external pure returns (uint256) {
        return Library.compound(principal, rate, periods);
    }
}

contract Lifecycle is Test {
    address bob = address(0xB0B);
    address carol = address(0xCA201);

    receive() external payable {}

    function setUp() public {
        vm.warp(1_700_000_000);
    }

    /// With the optimizer, `block.timestamp` is read once for each function.
    function _wait(uint256 time) private {
        vm.warp(vm.getBlockTimestamp() + time);
    }

    // Commodity: 31103476 nano-units per token of 10**18 units.

    function _commodity(int256 reserves) private returns (Commodity c, Feed f) {
        f = new Feed();
        f.set(reserves, block.timestamp, 0);
        c = new Commodity(address(f), 1 days);
    }

    function test_reserves_back_whole_tokens() public {
        (Commodity c,) = _commodity(31103476 * 10);
        c.mint(address(this), 10 ether);
        assertEq(c.requiredReserveBacking(), 31103476 * 10);
        vm.expectRevert("Commodity: insufficient reserves");
        c.mint(address(this), 1);
    }

    function test_the_decimals_of_the_feed_count() public {
        (Commodity c, Feed f) = _commodity(1);
        f.set(31103476 * 1e8, block.timestamp, 8);
        assertEq(c.attestedReserves(), 31103476);
        c.mint(address(this), 1 ether);
        vm.expectRevert("Commodity: insufficient reserves");
        c.mint(address(this), 1 ether);
    }

    function test_old_missing_and_negative_reserves_do_not_mint() public {
        (Commodity c, Feed f) = _commodity(1e30);
        f.set(1e30, block.timestamp - 1 days - 1, 0);
        vm.expectRevert("Commodity: attestation too old");
        c.mint(address(this), 1);
        f.set(1e30, 0, 0);
        vm.expectRevert("Commodity: no attestation");
        c.mint(address(this), 1);
        f.set(1e30, block.timestamp + 1, 0);
        vm.expectRevert("Commodity: no attestation");
        c.mint(address(this), 1);
        f.set(-1, block.timestamp, 0);
        vm.expectRevert("Commodity: no reserves attested");
        c.mint(address(this), 1);
    }

    function test_burned_but_undelivered_stays_backed() public {
        (Commodity c,) = _commodity(31103476 * 10);
        c.mint(address(this), 10 ether);
        uint256 id = c.requestPhysicalRedemption(4 ether);
        assertEq(c.undeliveredNanoUnits(), 31103476 * 4);
        vm.expectRevert("Commodity: insufficient reserves");
        c.mint(address(this), 1 ether);
        vm.expectRevert("Commodity: amount too small");
        c.requestPhysicalRedemption(1);
        c.fulfillRedemption(id);
        assertEq(c.undeliveredNanoUnits(), 0);
        c.mint(address(this), 4 ether);
    }

    function test_cash_pays_the_price_of_a_whole_token() public {
        (Commodity c,) = _commodity(1e30);
        c.mint(address(this), 2 ether);
        c.setSettlementPrice(3 ether);
        c.depositSettlementFunds{value: 10 ether}();
        uint256 before = address(this).balance;
        c.redeemForCash(0.5 ether);
        assertEq(address(this).balance - before, 1.5 ether);
        c.setSettlementPrice(1);
        vm.expectRevert("Commodity: amount too small");
        c.redeemForCash(1);
        assertEq(c.balanceOf(address(this)), 1.5 ether);
    }

    // Real estate: a lock-up of 30 days.

    function _estate() private returns (Estate e) {
        e = new Estate();
        e.setKycStatus(bob, true);
        e.setKycStatus(carol, true);
        _wait(30 days);
        e.transfer(bob, 100);
    }

    function test_a_transfer_of_nothing_or_little_does_not_lock_a_holder() public {
        Estate e = _estate();
        vm.expectRevert("RealEstate: sender in lock-up");
        vm.prank(bob);
        e.transfer(carol, 1);
        _wait(30 days);
        vm.prank(address(0xDEAD));
        e.transfer(bob, 0);
        assertEq(e.transferableBalanceOf(bob), 100);
        e.transfer(bob, 1);
        assertEq(e.lockedBalanceOf(bob), 1);
        vm.prank(bob);
        e.transfer(carol, 100);
        vm.expectRevert("RealEstate: sender in lock-up");
        vm.prank(bob);
        e.transfer(carol, 1);
    }

    /// Daily purchases: what is free is between what is 32 days old and what is 30 days old.
    function test_every_purchase_waits_for_its_own_time() public {
        Estate e = _estate();
        for (uint256 day = 1; day <= 120; day++) {
            _wait(1 days);
            e.transfer(bob, 1);
            uint256 free = e.transferableBalanceOf(bob);
            uint256 most = day >= 30 ? 100 + day - 30 : 0;
            uint256 least = day >= 32 ? 100 + day - 32 : 0;
            assertLe(free, most);
            assertGe(free, least);
        }
    }

    // Fractions: 100 of token 7 of FIRST, with SECOND as the curator.

    function _fraction() private returns (Fraction f) {
        vm.etch(FIRST, address(new Collection()).code);
        Collection(FIRST).give(SECOND, 7);
        vm.prank(address(0xDEAD));
        f = new Fraction();
        vm.startPrank(SECOND);
        Collection(FIRST).approve(address(f), 7);
        f.activate();
        vm.stopPrank();
    }

    function test_the_curator_not_the_deployer_has_the_vault() public {
        Fraction f = _fraction();
        assertEq(f.owner(), SECOND);
        assertEq(f.balanceOf(SECOND), 100);
        assertEq(f.balanceOf(address(0xDEAD)), 0);
        assertEq(Collection(FIRST).ownerOf(7), address(f));
    }

    function test_the_price_is_fixed_once_a_fraction_is_sold() public {
        Fraction f = _fraction();
        vm.startPrank(SECOND);
        f.setReservePrice(2000);
        vm.expectRevert("Vault: zero reserve");
        f.setReservePrice(0);
        f.transfer(bob, 1);
        vm.expectRevert("Vault: fractions sold");
        f.setReservePrice(1);
        vm.stopPrank();
        vm.expectRevert("Vault: below reserve");
        f.buyout{value: 1999}();
        f.buyoutProceeds();
    }

    function test_the_fee_goes_to_the_curator_after_a_change_of_owner() public {
        Fraction f = _fraction();
        vm.startPrank(SECOND);
        f.transferOwnership(carol);
        vm.stopPrank();
        vm.prank(carol);
        f.acceptOwnership();
        vm.deal(bob, 10_000);
        uint256 before = SECOND.balance;
        vm.prank(bob);
        f.buyout{value: 10_000}();
        assertEq(SECOND.balance - before, 100);
        assertEq(Collection(FIRST).ownerOf(7), bob);
        vm.prank(SECOND);
        f.redeemProceeds();
        assertEq(address(f).balance, 0);
    }

    function test_who_has_all_fractions_gets_the_token_once() public {
        Fraction f = _fraction();
        vm.startPrank(SECOND);
        f.redeemAll();
        assertEq(Collection(FIRST).ownerOf(7), SECOND);
        Collection(FIRST).approve(address(f), 7);
        vm.expectRevert("Vault: already redeemed");
        f.activate();
    }

    // A licence with a fee.

    function test_a_licence_with_a_fee_is_none_until_it_is_paid() public {
        Ip ip = new Ip();
        uint256 id = ip.mint(carol, "ipfs://a");
        uint256 until = block.timestamp + 10 days;
        vm.prank(carol);
        ip.grantLicense(id, bob, until, 5);
        assertFalse(ip.isLicensed(id, bob));
        vm.deal(bob, 100);
        vm.startPrank(bob);
        vm.expectRevert("IP: wrong fee");
        ip.acceptLicense{value: 4}(id, until);
        vm.expectRevert("IP: other terms");
        ip.acceptLicense{value: 5}(id, until + 1);
        ip.acceptLicense{value: 5}(id, until);
        vm.expectRevert("IP: no offer");
        ip.acceptLicense{value: 5}(id, until);
        vm.stopPrank();
        assertTrue(ip.isLicensed(id, bob));
        assertEq(carol.balance, 5);
        vm.warp(until + 1);
        assertFalse(ip.isLicensed(id, bob));
    }

    function test_an_offer_ends_with_the_ownership() public {
        Ip ip = new Ip();
        uint256 id = ip.mint(carol, "ipfs://a");
        uint256 until = block.timestamp + 10 days;
        vm.startPrank(carol);
        ip.grantLicense(id, bob, until, 5);
        ip.transferFrom(carol, SECOND, id);
        vm.stopPrank();
        vm.deal(bob, 5);
        vm.expectRevert("IP: offer of a former owner");
        vm.prank(bob);
        ip.acceptLicense{value: 5}(id, until);
        vm.prank(SECOND);
        ip.grantLicense(id, bob, until, 0);
        assertTrue(ip.isLicensed(id, bob));
    }

    // Revenue: 60 and 40 percent, every week.

    function test_revenue_waits_for_the_next_week() public {
        vm.warp(604800 * 3000 + 10);
        Revenue r = new Revenue();
        payable(address(r)).transfer(1000);
        assertEq(r.pendingPayment(FIRST), 0);
        vm.expectRevert("RevShare: nothing due");
        r.release(FIRST);
        vm.warp(604800 * 3001);
        r.release(FIRST);
        assertEq(FIRST.balance, 600);
        // What comes in now is for the next week, for both.
        payable(address(r)).transfer(1000);
        assertEq(r.pendingPayment(FIRST), 0);
        r.release(SECOND);
        assertEq(SECOND.balance, 400);
        vm.warp(604800 * 3002);
        r.release(SECOND);
        r.release(FIRST);
        assertEq(FIRST.balance, 1200);
        assertEq(SECOND.balance, 800);
    }

    // Pause: at most one day, guardian FIRST, governance SECOND.

    function test_a_guardian_cannot_pause_for_ever() public {
        Pause p = new Pause();
        bytes32 scope = p.SCOPE_PAYMENTS();
        vm.startPrank(FIRST);
        p.pause(scope);
        _wait(1 days);
        assertFalse(p.isPaused(scope));
        vm.expectRevert("Pause: wait after the last pause");
        p.pause(scope);
        // Another scope is not concerned.
        p.pause(p.SCOPE_WITHDRAWALS());
        vm.stopPrank();
        vm.prank(SECOND);
        p.rearm(scope);
        vm.prank(FIRST);
        p.pause(scope);
        _wait(2 days);
        vm.prank(FIRST);
        p.pause(scope);
        assertTrue(p.isPaused(scope));
    }

    function test_a_rollback_reaches_the_canaries() public {
        Rollout r = new Rollout(carol);
        r.setAllowlist(bob, true);
        assertFalse(r.isActiveFor(bob));
        r.activate();
        assertTrue(r.isActiveFor(bob));
        vm.prank(carol);
        r.rollback();
        assertFalse(r.isActiveFor(bob));
    }

    // Healing: values of 10 to 100, recovery after an hour, a reward of 1000.

    function test_strangers_do_not_report() public {
        Healing h = new Healing();
        bytes32 key = h.INV_PAYMENTS();
        vm.expectRevert("Heal: not reporter");
        vm.prank(bob);
        h.reportHealth(key, 50);
        h.setReporter(bob, true);
        vm.prank(bob);
        h.reportHealth(key, 50);
    }

    function test_only_a_recovery_that_lasted_is_rewarded() public {
        Healing h = new Healing();
        vm.deal(address(h), 10_000);
        h.setReporter(bob, true);
        bytes32 key = h.INV_PAYMENTS();
        vm.startPrank(bob);
        for (uint256 i; i < 10; i++) h.reportHealth(key, i % 2 == 0 ? 999 : 50);
        assertEq(bob.balance, 0);
        _wait(3600);
        h.reportHealth(key, 50);
        assertEq(bob.balance, 1000);
        assertTrue(h.isOperational(key));
    }

    function test_a_breach_restores_only_what_was_committed() public {
        Healing h = new Healing();
        bytes32 key = h.INV_PAYMENTS();
        h.setParam("fee", 7);
        h.commitCheckpoint();
        h.setParam("fee", 8);
        h.setParam("limit", 42);
        h.reportHealth(key, 999);
        assertEq(h.param("fee"), 7);
        assertEq(h.param("limit"), 42);
    }

    function test_an_escrow_releases_what_arrives_later() public {
        Escrow e = new Escrow{value: 5}();
        vm.expectRevert("Timelock active");
        e.release();
        _wait(3600);
        e.release();
        payable(address(e)).transfer(7);
        e.release();
        assertEq(FIRST.balance, 12);
        assertEq(e.released(), 12);
        vm.expectRevert("Nothing to release");
        e.release();
    }

    function test_a_prohibited_user_stays_prohibited() public {
        Kyc k = new Kyc();
        vm.prank(bob);
        k.submitKyc();
        k.setRiskLevel(bob, Kyc.RiskLevel.Prohibited);
        vm.expectRevert("Prohibited");
        k.approveKyc(bob, 2, true, true, true, true, Kyc.RiskLevel.Low);
        k.setRiskLevel(bob, Kyc.RiskLevel.Low);
        k.approveKyc(bob, 2, true, true, true, true, Kyc.RiskLevel.Low);
        assertTrue(k.isKycVerified(bob));
    }

    function test_the_library_is_linked() public {
        assertGt(address(Library).code.length, 0);
        User u = new User();
        u.push(9);
        assertEq(u.get(0), 9);
        vm.expectRevert("Index out of bounds");
        u.get(1);
        // 10 percent, twice.
        assertEq(u.grow(1000, 100_000, 2), 1210);
    }

    // Several chains: the chain id is switched between the contracts.

    uint256 constant HOME = 1;
    uint256 constant AWAY = 10;
    uint256[3] keys = [uint256(11), 12, 13];

    bytes32 constant MESSAGE = keccak256(
        "Message(uint256 fromChainId,address fromContract,uint256 nonce,bytes32 contentHash)"
    );
    bytes32 constant VALIDATORS =
        keccak256("Validators(address[] validators,uint256 threshold,uint256 epoch)");

    function _validators() private view returns (address[] memory all) {
        all = new address[](3);
        for (uint256 i; i < 3; i++) all[i] = vm.addr(keys[i]);
    }

    function _signed(bytes32 domain, bytes32 message, uint256 first, uint256 count)
        private
        view
        returns (bytes[] memory all)
    {
        all = new bytes[](count);
        uint256[] memory used = new uint256[](count);
        for (uint256 i; i < count; i++) used[i] = keys[first + i];
        for (uint256 i; i < count; i++) {
            for (uint256 j = i + 1; j < count; j++) {
                if (vm.addr(used[j]) < vm.addr(used[i])) (used[i], used[j]) = (used[j], used[i]);
            }
            bytes32 digest = keccak256(abi.encodePacked("\x19\x01", domain, message));
            (uint8 v, bytes32 r, bytes32 s) = vm.sign(used[i], digest);
            all[i] = abi.encodePacked(r, s, v);
        }
    }

    function _domain(address at, string memory name, uint256 chain) private pure returns (bytes32) {
        return keccak256(
            abi.encode(
                keccak256(
                    "EIP712Domain(string name,string version,uint256 chainId,address verifyingContract)"
                ),
                keccak256(bytes(name)),
                keccak256("1"),
                chain,
                at
            )
        );
    }

    function _message(uint256 from, address peer, uint256 number, bytes memory content)
        private
        pure
        returns (bytes32)
    {
        return keccak256(abi.encode(MESSAGE, from, peer, number, keccak256(content)));
    }

    function _coins() private returns (Coin home, Coin away) {
        vm.chainId(HOME);
        home = new Coin("SMP", HOME, 1000, _validators(), 2);
        vm.chainId(AWAY);
        away = new Coin("SMP", HOME, 0, _validators(), 2);
        away.setPeer(HOME, address(home));
        vm.chainId(HOME);
        home.setPeer(AWAY, address(away));
    }

    function test_a_token_has_one_supply_on_all_chains() public {
        (Coin home, Coin away) = _coins();
        home.bridgeOut(bob, 400, AWAY);
        assertEq(home.totalSupply(), 600);
        bytes memory content = abi.encode(bob, uint256(400));
        bytes32 domain = _domain(address(away), "SampleCrossChainToken", AWAY);
        bytes32 message = _message(HOME, address(home), 1, content);
        bytes[] memory two = _signed(domain, message, 0, 2);
        vm.chainId(AWAY);
        vm.expectRevert("Not enough signatures");
        away.bridgeIn(bob, 400, HOME, 1, _signed(domain, message, 0, 1));
        vm.expectRevert();
        away.bridgeIn(bob, 401, HOME, 1, two);
        vm.expectRevert();
        away.bridgeIn(carol, 400, HOME, 1, two);
        vm.expectRevert();
        away.bridgeIn(bob, 400, HOME, 2, two);
        away.bridgeIn(bob, 400, HOME, 1, two);
        assertEq(away.balanceOf(bob), 400);
        assertEq(home.totalSupply() + away.totalSupply(), 1000);
        vm.expectRevert("Already received");
        away.bridgeIn(bob, 400, HOME, 1, two);
        // And back.
        vm.prank(bob);
        away.bridgeOut(carol, 150, HOME);
        bytes32 back = _message(AWAY, address(away), 1, abi.encode(carol, uint256(150)));
        vm.chainId(HOME);
        domain = _domain(address(home), "SampleCrossChainToken", HOME);
        home.bridgeIn(carol, 150, AWAY, 1, _signed(domain, back, 1, 2));
        assertEq(home.balanceOf(carol), 150);
        assertEq(home.totalSupply() + away.totalSupply(), 1000);
    }

    function test_nobody_creates_tokens_without_the_validators() public {
        (Coin home, Coin away) = _coins();
        vm.chainId(AWAY);
        bytes32 message = _message(HOME, address(home), 1, abi.encode(bob, uint256(5)));
        bytes32 domain = _domain(address(away), "SampleCrossChainToken", AWAY);
        // Twice the same signature.
        bytes[] memory one = _signed(domain, message, 0, 1);
        bytes[] memory twice = new bytes[](2);
        (twice[0], twice[1]) = (one[0], one[0]);
        vm.expectRevert("Signatures not in order");
        away.bridgeIn(bob, 5, HOME, 1, twice);
        // Signatures for the other chain.
        domain = _domain(address(away), "SampleCrossChainToken", HOME);
        bytes[] memory foreign = _signed(domain, message, 0, 2);
        vm.expectRevert();
        away.bridgeIn(bob, 5, HOME, 1, foreign);
        vm.expectRevert("No peer on that chain");
        away.bridgeIn(bob, 5, 77, 1, twice);
        vm.expectRevert("No peer on that chain");
        home.bridgeOut(bob, 5, 77);
        vm.expectRevert("Peer already set");
        away.setPeer(HOME, bob);
        vm.expectRevert("The supply is created on the home chain");
        new Coin("SMP", HOME, 5, _validators(), 2);
        vm.expectRevert("Invalid threshold");
        new Coin("SMP", HOME, 0, _validators(), 1);
    }

    function test_validators_change_themselves() public {
        (Coin home,) = _coins();
        address[] memory next = new address[](1);
        next[0] = carol;
        bytes32 change = keccak256(
            abi.encode(VALIDATORS, keccak256(abi.encodePacked(next)), uint256(1), home.epoch())
        );
        bytes[] memory two =
            _signed(_domain(address(home), "SampleCrossChainToken", HOME), change, 0, 2);
        home.setValidators(next, 1, two);
        assertTrue(home.isValidator(carol));
        assertFalse(home.isValidator(vm.addr(keys[0])));
        vm.expectRevert();
        home.setValidators(_validators(), 2, two);
    }

    function test_a_collectible_is_on_one_chain() public {
        vm.chainId(HOME);
        Art home = new Art("ART", HOME, _validators(), 2);
        vm.chainId(AWAY);
        Art away = new Art("ART", HOME, _validators(), 2);
        away.setPeer(HOME, address(home));
        vm.expectRevert("Tokens are created on the home chain");
        away.mint(bob, "ipfs://a");
        vm.chainId(HOME);
        home.setPeer(AWAY, address(away));
        home.mint(bob, "ipfs://0");
        uint256 id = home.mint(bob, "ipfs://a");
        vm.expectRevert();
        home.bridgeOut(carol, id, AWAY);
        vm.prank(bob);
        home.bridgeOut(carol, id, AWAY);
        vm.expectRevert();
        home.ownerOf(id);
        bytes32 domain = _domain(address(away), "SampleCrossChainNFT", AWAY);
        bytes32 message = _message(HOME, address(home), 1, abi.encode(carol, id, "ipfs://a"));
        bytes[] memory two = _signed(domain, message, 0, 2);
        vm.chainId(AWAY);
        vm.expectRevert();
        away.bridgeIn(carol, id, "ipfs://b", HOME, 1, two);
        away.bridgeIn(carol, id, "ipfs://a", HOME, 1, two);
        assertEq(away.ownerOf(id), carol);
        assertEq(away.tokenURI(id), "ipfs://a");
        // A new token at home gets another number.
        vm.chainId(HOME);
        assertEq(home.mint(bob, ""), id + 1);
    }

    function test_liquidity_is_what_was_paid_and_reported() public {
        Token t = new Token();
        vm.chainId(HOME);
        Pool home = new Pool(_validators(), 2);
        vm.chainId(AWAY);
        Pool away = new Pool(_validators(), 2);
        away.setPeer(HOME, address(home));
        bytes32 id = away.createPool("dollars", IERC20Metadata(address(t)));
        t.give(carol, 300);
        vm.startPrank(carol);
        t.approve(address(away), 300);
        away.addLiquidity(id, 300);
        vm.stopPrank();
        vm.chainId(HOME);
        home.setPeer(AWAY, address(away));
        assertEq(home.createPool("dollars", IERC20Metadata(address(t))), id);
        t.give(bob, 100);
        vm.startPrank(bob);
        vm.expectRevert("Unknown pool");
        home.addLiquidity("p", 999);
        vm.expectRevert();
        home.addLiquidity(id, 999);
        t.approve(address(home), 100);
        home.addLiquidity(id, 100);
        (uint256 total, uint256 oldest) = home.getTotalLiquidity(id);
        assertEq(total, 100);
        assertEq(oldest, 0);
        // A claim moves to the other chain and is paid from what is there.
        home.moveClaim(id, bob, 80, AWAY);
        vm.expectRevert("Insufficient claim");
        home.removeLiquidity(id, 21);
        vm.stopPrank();
        bytes memory content = abi.encode(keccak256("claim"), id, bob, uint256(80));
        bytes32 domain = _domain(address(away), "SampleUnifiedLiquidity", AWAY);
        bytes32 message = _message(HOME, address(home), 1, content);
        bytes[] memory two = _signed(domain, message, 0, 2);
        vm.chainId(AWAY);
        away.receiveClaim(id, bob, 80, HOME, 1, two);
        // The signatures for a claim are none for a report.
        vm.expectRevert();
        away.receiveReport(id, 80, HOME, 1, two);
        vm.prank(bob);
        away.removeLiquidity(id, 80);
        assertEq(t.balanceOf(bob), 80);
        away.reportLiquidity(id, HOME);
        content = abi.encode(keccak256("report"), id, uint256(220));
        message = _message(AWAY, address(away), 1, content);
        domain = _domain(address(home), "SampleUnifiedLiquidity", HOME);
        two = _signed(domain, message, 0, 2);
        vm.chainId(HOME);
        home.receiveReport(id, 220, AWAY, 1, two);
        (total, oldest) = home.getTotalLiquidity(id);
        assertEq(total, 320);
        assertEq(oldest, block.timestamp);
        vm.expectRevert("Older than the last report");
        home.receiveReport(id, 220, AWAY, 1, two);
    }

    function test_a_claim_waits_for_liquidity() public {
        Token t = new Token();
        vm.chainId(HOME);
        Pool home = new Pool(_validators(), 2);
        home.setPeer(AWAY, address(0xA));
        bytes32 id = home.createPool("dollars", IERC20Metadata(address(t)));
        bytes32 message = _message(
            AWAY, address(0xA), 1, abi.encode(keccak256("claim"), id, bob, uint256(5))
        );
        bytes32 domain = _domain(address(home), "SampleUnifiedLiquidity", HOME);
        home.receiveClaim(id, bob, 5, AWAY, 1, _signed(domain, message, 0, 2));
        vm.prank(bob);
        vm.expectRevert("Not enough liquidity on this chain");
        home.removeLiquidity(id, 5);
        home.pause();
        vm.prank(bob);
        vm.expectRevert();
        home.moveClaim(id, bob, 5, AWAY);
    }
}

/// An endpoint that carries messages between contracts of this chain
contract Endpoint {
    uint256 public constant FEE = 0.01 ether;
    uint64 public nonce;
    address public delegate;
    bytes public options;

    function setDelegate(address to) external {
        delegate = to;
    }

    function quote(ILayerZeroEndpoint.MessagingParams calldata params, address)
        external
        pure
        returns (ILayerZeroEndpoint.MessagingFee memory)
    {
        return ILayerZeroEndpoint.MessagingFee(FEE + params.message.length, 0);
    }

    function send(ILayerZeroEndpoint.MessagingParams calldata params, address refund)
        external
        payable
        returns (ILayerZeroEndpoint.MessagingReceipt memory receipt)
    {
        uint256 fee = FEE + params.message.length;
        require(msg.value >= fee, "Too little paid");
        options = params.options;
        receipt.nonce = ++nonce;
        receipt.guid = keccak256(abi.encode(msg.sender, nonce));
        (bool paid,) = refund.call{value: msg.value - fee}("");
        require(paid);
    }

    function deliver(Letters to, Origin calldata origin, bytes calldata message) external payable {
        to.lzReceive{value: msg.value}(origin, keccak256("guid"), message, msg.sender, "");
    }
}

/// Acts on what it receives
contract Listener is Letters {
    bytes public last;

    constructor(address endpoint) Letters(endpoint) {}

    function _onMessage(uint32, bytes calldata message) internal override {
        require(message.length > 0, "Nothing said");
        last = message;
    }
}

contract Gateway {
    mapping(bytes32 => bool) public approved;
    bytes32 public called;

    function callContract(string calldata chain, string calldata to, bytes calldata payload) external {
        called = keccak256(abi.encode(msg.sender, chain, to, payload));
    }

    function approve(bytes32 id, string calldata chain, string calldata from, address to, bytes calldata payload)
        external
    {
        approved[keccak256(abi.encode(id, chain, from, to, keccak256(payload)))] = true;
    }

    function validateContractCall(bytes32 id, string calldata chain, string calldata from, bytes32 hash)
        external
        returns (bool valid)
    {
        bytes32 key = keccak256(abi.encode(id, chain, from, msg.sender, hash));
        valid = approved[key];
        delete approved[key];
    }
}

contract GasService {
    bytes32 public paidFor;

    function estimateGasFee(string calldata, string calldata, bytes calldata payload, uint256 gas, bytes calldata)
        public
        pure
        returns (uint256)
    {
        return gas * 2 + payload.length;
    }

    function payGas(
        address sender,
        string calldata chain,
        string calldata to,
        bytes calldata payload,
        uint256 gas,
        bool estimate,
        address refund,
        bytes calldata params
    ) external payable {
        require(params.length == 0 && estimate, "params");
        require(msg.value >= estimateGasFee(chain, to, payload, gas, params), "InsufficientGasPayment");
        paidFor = keccak256(abi.encode(sender, chain, to, payload, refund));
    }
}

contract MessagesTest is Test {
    receive() external payable {}

    bytes32 private constant PEER = bytes32(uint256(uint160(FIRST)));

    function test_a_letter_is_paid_for_and_goes_to_the_peer() public {
        Endpoint endpoint = new Endpoint();
        Letters letters = new Letters(address(endpoint));
        assertEq(endpoint.delegate(), address(this));
        vm.expectRevert("No peer");
        letters.quoteMessage(30101, "hello", 60000);
        letters.setPeer(30101, PEER);
        uint256 fee = letters.quoteMessage(30101, "hello", 60000);
        assertEq(fee, endpoint.FEE() + 5);
        vm.expectRevert("Too little paid");
        letters.sendMessage{value: fee - 1}(30101, "hello", 60000);
        uint256 before = address(this).balance;
        bytes32 guid = letters.sendMessage{value: fee + 7}(30101, "hello", 60000);
        assertEq(before - address(this).balance, fee);
        assertEq(guid, keccak256(abi.encode(address(letters), uint64(1))));
        // What OptionsBuilder of LayerZero makes of 60000 gas
        assertEq(endpoint.options(), hex"0003010011010000000000000000000000000000ea60");
        vm.prank(SECOND);
        vm.expectRevert();
        letters.sendMessage(30101, "hello", 60000);
    }

    function test_only_letters_of_peers_arrive() public {
        Endpoint endpoint = new Endpoint();
        Listener letters = new Listener(address(endpoint));
        Origin memory origin = Origin(30101, PEER, 1);
        assertFalse(letters.allowInitializePath(origin));
        assertFalse(letters.allowInitializePath(Origin(30101, 0, 1)));
        vm.expectRevert("Not a peer");
        endpoint.deliver(letters, origin, "hello");
        letters.setPeer(30101, PEER);
        assertTrue(letters.allowInitializePath(origin));
        vm.expectRevert("Only the endpoint");
        letters.lzReceive(origin, 0, "hello", address(this), "");
        vm.expectRevert("Takes no coins");
        endpoint.deliver{value: 1}(letters, origin, "hello");
        vm.expectRevert("Not a peer");
        endpoint.deliver(letters, Origin(30102, PEER, 1), "hello");
        vm.expectRevert("Nothing said");
        endpoint.deliver(letters, origin, "");
        endpoint.deliver(letters, origin, "hello");
        assertEq(letters.last(), "hello");
    }

    function test_a_call_pays_for_its_gas() public {
        (Gateway gateway, GasService service) = (new Gateway(), new GasService());
        Calls calls = new Calls(address(gateway), address(service));
        vm.expectRevert("No peer");
        calls.callRemote("base", "hello", 1000);
        calls.setPeer("base", "0xPeer");
        uint256 fee = calls.quoteCall("base", "hello", 1000);
        assertEq(fee, 2005);
        vm.expectRevert("InsufficientGasPayment");
        calls.callRemote{value: fee - 1}("base", "hello", 1000);
        assertEq(gateway.called(), 0);
        calls.callRemote{value: fee}("base", "hello", 1000);
        assertEq(address(service).balance, fee);
        assertEq(service.paidFor(), keccak256(abi.encode(address(calls), "base", "0xPeer", bytes("hello"), address(this))));
        assertEq(gateway.called(), keccak256(abi.encode(address(calls), "base", "0xPeer", bytes("hello"))));
        vm.prank(SECOND);
        vm.expectRevert();
        calls.callRemote("base", "hello", 1000);
    }

    function test_only_approved_calls_of_peers_arrive_once() public {
        Gateway gateway = new Gateway();
        Calls calls = new Calls(address(gateway), address(new GasService()));
        calls.setPeer("base", "0xPeer");
        vm.expectRevert("Not approved by the gateway");
        calls.execute(bytes32(uint256(1)), "base", "0xPeer", "hello");
        gateway.approve(bytes32(uint256(1)), "base", "0xPeer", address(calls), "hello");
        gateway.approve(bytes32(uint256(2)), "base", "0xOther", address(calls), "hello");
        vm.expectRevert("Not a peer");
        calls.execute(bytes32(uint256(2)), "base", "0xOther", "hello");
        vm.expectRevert("No peer");
        calls.execute(bytes32(uint256(2)), "celo", "", "hello");
        vm.expectRevert("Not approved by the gateway");
        calls.execute(bytes32(uint256(1)), "base", "0xPeer", "goodbye");
        calls.execute(bytes32(uint256(1)), "base", "0xPeer", "hello");
        vm.expectRevert("Not approved by the gateway");
        calls.execute(bytes32(uint256(1)), "base", "0xPeer", "hello");
    }
}
