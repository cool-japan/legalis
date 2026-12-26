// SPDX-License-Identifier: Apache-2.0
pragma solidity ^0.8.24;

// What the PLONK verifiers do with proofs of snarkjs, for Foundry. `plonk_evm.json` tells how
// to run it. The proofs, and the keys that the verifiers were written from, are in
// `plonk_proofs.json`:
//   small: (a * b + 7) * a and a + b + shift, for a shift that is public
//   tiny: a * a, whose key has commitments that are the point at infinity
//   statute: the circuit private_statute_hidden_circuit.circom of the golden files

import {Test} from "forge-std/Test.sol";
import {Sample as Small} from "../src/plonk_verifier.sol";
import {Sample as Tiny} from "../src/plonk_verifier_one_input.sol";
import {Sample as OfStatute} from "../src/plonk_verifier_statute.sol";
import {PrivateHousingSupport as Statute, IPlonkVerifier4} from "../src/private_statute_hidden.sol";

uint256 constant P = 21888242871839275222246405745257275088696311157297823662689037894645226208583;
uint256 constant R = 21888242871839275222246405745257275088548364400416034343698204186575808495617;

contract PlonkTest is Test {
    string private json;
    Small private small;

    function setUp() public {
        json = vm.readFile("test/plonk_proofs.json");
        small = new Small();
    }

    function _proof(string memory of_) private view returns (uint256[24] memory proof) {
        uint256[] memory words = vm.parseJsonUintArray(json, string.concat(".", of_, ".proof"));
        assertEq(words.length, 24);
        for (uint256 i = 0; i < 24; i++) proof[i] = words[i];
    }

    function _inputs(string memory of_) private view returns (uint256[] memory) {
        return vm.parseJsonUintArray(json, string.concat(".", of_, ".publicInputs"));
    }

    function _small() private view returns (uint256[24] memory proof, uint256[3] memory inputs) {
        proof = _proof("small");
        uint256[] memory read = _inputs("small");
        assertEq(read.length, 3);
        inputs = [read[0], read[1], read[2]];
    }

    function test_ProofsOfSnarkjsAreAccepted() public {
        (uint256[24] memory proof, uint256[3] memory inputs) = _small();
        assertEq(inputs[0], 66);
        assertEq(inputs[1], 17);
        assertEq(inputs[2], 9);
        assertTrue(small.verifyProof(proof, inputs));
        uint256[1] memory one = [_inputs("tiny")[0]];
        assertEq(one[0], 144);
        assertTrue(new Tiny().verifyProof(_proof("tiny"), one));
        assertFalse(new Tiny().verifyProof(proof, one));
    }

    function test_EveryPublicInputCounts() public view {
        (uint256[24] memory proof, uint256[3] memory inputs) = _small();
        for (uint256 i = 0; i < 3; i++) {
            uint256 right = inputs[i];
            inputs[i] = right + 1;
            assertFalse(small.verifyProof(proof, inputs));
            inputs[i] = 0;
            assertFalse(small.verifyProof(proof, inputs));
            // The same number for the equation, but another word
            inputs[i] = right + R;
            assertFalse(small.verifyProof(proof, inputs));
            inputs[i] = right;
        }
        assertTrue(small.verifyProof(proof, inputs));
    }

    function test_EveryWordOfTheProofCounts() public view {
        (uint256[24] memory proof, uint256[3] memory inputs) = _small();
        for (uint256 i = 0; i < 24; i++) {
            uint256 right = proof[i];
            uint256[5] memory wrong =
                [addmod(right, 1, R), 0, type(uint256).max, right + (i < 18 ? P : R), right ^ (1 << 7)];
            for (uint256 j = 0; j < 5; j++) {
                proof[i] = wrong[j];
                assertFalse(small.verifyProof(proof, inputs));
            }
            proof[i] = right;
        }
        assertTrue(small.verifyProof(proof, inputs));
    }

    /// Points that are on the curve, so that only the equation can refuse them
    function test_EveryPointOfTheProofCounts() public view {
        (uint256[24] memory proof, uint256[3] memory inputs) = _small();
        for (uint256 i = 0; i < 18; i += 2) {
            (uint256 x, uint256 y) = (proof[i], proof[i + 1]);
            uint256[2][4] memory wrong =
                [[uint256(1), 2], [uint256(0), 0], [x, P - y], [proof[(i + 2) % 18], proof[(i + 3) % 18]]];
            for (uint256 j = 0; j < 4; j++) {
                (proof[i], proof[i + 1]) = (wrong[j][0], wrong[j][1]);
                assertFalse(small.verifyProof(proof, inputs));
            }
            (proof[i], proof[i + 1]) = (x, y);
        }
        assertTrue(small.verifyProof(proof, inputs));
    }

    /// A precompiled contract that fails takes all the gas it was given
    function test_ARefusedProofDoesNotTakeTheForwardedGas() public view {
        (uint256[24] memory proof, uint256[3] memory inputs) = _small();
        for (uint256 i = 0; i < 18; i += 2) {
            uint256 right = proof[i + 1];
            proof[i + 1] = addmod(right, 1, P);
            uint256 before = gasleft();
            assertFalse(small.verifyProof{gas: 30_000_000}(proof, inputs));
            assertLt(before - gasleft(), 1_000_000);
            proof[i + 1] = right;
        }
        assertTrue(small.verifyProof{gas: 1_000_000}(proof, inputs));
    }

    function test_AnEmptyProofIsRefused() public view {
        uint256[24] memory proof;
        uint256[3] memory inputs;
        assertFalse(small.verifyProof(proof, inputs));
    }

    /// The whole way: the circuit, the verifier and the contract of one statute
    function test_AStatuteIsExecutedWithAProof() public {
        uint256[24] memory proof = _proof("statute");
        uint256[] memory inputs = _inputs("statute");
        assertEq(inputs.length, 4);
        Statute statute = new Statute(address(new OfStatute()));
        (bytes32 nullifier, bytes32 facts, uint256 time) =
            (bytes32(inputs[0]), bytes32(inputs[1]), inputs[3]);
        assertEq(inputs[2], statute.STATUTE_ID());
        statute.setFactsCommitment(facts, true);
        vm.warp(time + 60);
        bytes memory encoded = abi.encode(proof);

        vm.expectRevert("Invalid zero-knowledge proof");
        statute.executePrivate(facts, time, bytes32(uint256(nullifier) + 1), encoded);
        vm.expectRevert("Invalid zero-knowledge proof");
        statute.executePrivate(facts, time + 1, nullifier, encoded);
        assertTrue(statute.executePrivate(facts, time, nullifier, encoded));
        vm.expectRevert("Nullifier already used");
        statute.executePrivate(facts, time, nullifier, encoded);
    }
}
