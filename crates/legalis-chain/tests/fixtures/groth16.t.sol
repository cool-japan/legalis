// SPDX-License-Identifier: MIT
pragma solidity ^0.8.0;

// What the generated Groth16 verifiers do with points that are on no curve.
// That they accept a real proof is in defi_evm.json (the rollup). How the
// results are made and renewed: groth16_evm.json.

import {Test} from "forge-std/Test.sol";
import {Sample as OfStatute} from "../src/groth16_verifier.sol";
import {Sample as OfRollup} from "../src/rollup_verifier.sol";

interface IVerifier {
    function verifyProof(
        uint256[2] calldata a,
        uint256[2][2] calldata b,
        uint256[2] calldata c,
        uint256[] calldata publicInputs
    ) external view returns (bool);
}

contract Groth16Test is Test {
    // Points of the curves: the generators
    uint256[2] private g1 = [uint256(1), 2];
    uint256[2][2] private g2 = [
        [
            11559732032986387107991004021392285783925812861821192530917403151452391805634,
            10857046999023057135944570762232829481370756359578518086990519993285655852781
        ],
        [
            4082367875863433681332203403145435568316851327593401208105741076214120093531,
            8495653923123431417604973247489272438418190587263600148770280649306958101930
        ]
    ];

    /// Refused for less than two valid proofs cost, whatever is forwarded
    function _refused(
        IVerifier verifier,
        uint256[2] memory a,
        uint256[2][2] memory b,
        uint256[2] memory c,
        uint256 inputs
    ) private view {
        uint256[] memory publicInputs = new uint256[](inputs);
        uint256 before = gasleft();
        assertFalse(verifier.verifyProof{gas: 30_000_000}(a, b, c, publicInputs));
        assertLt(before - gasleft(), 600_000);
    }

    function _test(IVerifier verifier, uint256 inputs) private view {
        uint256[2] memory off = [uint256(1), 3];
        uint256[2][2] memory offB = g2;
        offB[1][1] += 1;
        _refused(verifier, g1, g2, g1, inputs);
        _refused(verifier, off, g2, g1, inputs);
        _refused(verifier, g1, offB, g1, inputs);
        _refused(verifier, g1, g2, off, inputs);
        _refused(verifier, g1, g2, [type(uint256).max, 2], inputs);
        _refused(verifier, off, offB, off, inputs);
    }

    function test_ARefusedProofOfAStatuteDoesNotTakeTheForwardedGas() public {
        _test(IVerifier(address(new OfStatute())), 5);
    }

    function test_ARefusedProofOfARollupDoesNotTakeTheForwardedGas() public {
        _test(IVerifier(address(new OfRollup())), 6);
    }
}
