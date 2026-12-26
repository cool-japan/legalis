// SPDX-License-Identifier: MIT
pragma solidity ^0.8.0;

/// @title __NAME__
/// @notice Verifies PLONK proofs over BN254 with __INPUTS__ public inputs, for a circuit of
/// 2**__POWER__ rows
/// @dev https://eprint.iacr.org/2019/953, with the transcript of snarkjs: Keccak-256 of the words
/// of 32 bytes, reduced modulo R. A point is two words, the point at infinity (0, 0)
contract __NAME__ {
    /// @dev Order of the groups; scalars are below it
    uint256 private constant R = __R__;
    /// @dev Field of the coordinates
    uint256 private constant P = __P__;

    uint256 private constant INPUTS = __INPUTS__;
    uint256 private constant ROWS = 2 ** __POWER__;
    /// @dev Generates the group of the rows
    uint256 private constant ROOT = __ROOT__;
    /// @dev The cosets of the second and the third column
    uint256 private constant K1 = __K1__;
    uint256 private constant K2 = __K2__;

    // The commitments to the gates and to the wiring of the circuit
__COMMITMENTS__
    // The secret of the setup times the generator of G2, and that generator
    uint256 private constant X2_X1 = __X2_X1__;
    uint256 private constant X2_X0 = __X2_X0__;
    uint256 private constant X2_Y1 = __X2_Y1__;
    uint256 private constant X2_Y0 = __X2_Y0__;
    uint256 private constant G2_X1 = __G2_X1__;
    uint256 private constant G2_X0 = __G2_X0__;
    uint256 private constant G2_Y1 = __G2_Y1__;
    uint256 private constant G2_Y0 = __G2_Y0__;

    // Where the parts of a proof are: points, then evaluations
    uint256 private constant A = 0;
    uint256 private constant B = 2;
    uint256 private constant C = 4;
    uint256 private constant Z = 6;
    uint256 private constant T1 = 8;
    uint256 private constant T2 = 10;
    uint256 private constant T3 = 12;
    uint256 private constant W_XI = 14;
    uint256 private constant W_XIW = 16;
    uint256 private constant POINTS_END = 18;
    uint256 private constant EVAL_A = 18;
    uint256 private constant EVAL_B = 19;
    uint256 private constant EVAL_C = 20;
    uint256 private constant EVAL_S1 = 21;
    uint256 private constant EVAL_S2 = 22;
    uint256 private constant EVAL_ZW = 23;

    struct Challenges {
        uint256 beta;
        uint256 gamma;
        uint256 alpha;
        uint256 xi;
        uint256 v;
        uint256 u;
        /// xi ** ROWS
        uint256 xin;
        /// The first Lagrange polynomial at xi
        uint256 l1;
        /// The polynomial of the public inputs at xi
        uint256 pi;
    }

    /// @notice Whether the proof is valid for the public inputs
    /// @param proof A, B, C, Z, T1, T2, T3, Wxi, Wxiw, then a, b, c, s1, s2 at xi and z at xi * ROOT
    /// @param publicInputs Public inputs in the order of the circuit
    function verifyProof(uint256[24] calldata proof, uint256[__INPUTS__] calldata publicInputs)
        external
        view
        returns (bool)
    {
        for (uint256 i = 0; i < POINTS_END; i += 2) {
            if (!_isPoint(proof[i], proof[i + 1])) return false;
        }
        for (uint256 i = POINTS_END; i < 24; i++) {
            if (proof[i] >= R) return false;
        }
        for (uint256 i = 0; i < INPUTS; i++) {
            if (publicInputs[i] >= R) return false;
        }
        Challenges memory c = _challenges(proof, publicInputs);
        if (!_evaluate(c, publicInputs)) return false;

        // e(Wxi + u Wxiw, X2) == e(xi Wxi + u xi ROOT Wxiw + F - E, G2)
        uint256[2] memory left;
        if (!_addScaled(left, proof[W_XI], proof[W_XI + 1], 1)) return false;
        if (!_addScaled(left, proof[W_XIW], proof[W_XIW + 1], c.u)) return false;
        uint256[2] memory right;
        if (!_addScaled(right, proof[W_XI], proof[W_XI + 1], c.xi)) return false;
        if (
            !_addScaled(
                right,
                proof[W_XIW],
                proof[W_XIW + 1],
                mulmod(mulmod(c.u, c.xi, R), ROOT, R)
            )
        ) return false;
        if (!_addGates(right, proof)) return false;
        if (!_addWiring(right, proof, c)) return false;
        if (!_addQuotient(right, proof, c)) return false;
        if (!_addOpenings(right, proof, c)) return false;
        return _pairing(left, right);
    }

    function _isPoint(uint256 x, uint256 y) private pure returns (bool) {
        if (x >= P || y >= P) return false;
        if (x == 0 && y == 0) return true;
        return mulmod(y, y, P) == addmod(mulmod(mulmod(x, x, P), x, P), 3, P);
    }

    function _digest(uint256[] memory words) private pure returns (uint256) {
        return uint256(keccak256(abi.encodePacked(words))) % R;
    }

    function _challenges(uint256[24] calldata proof, uint256[__INPUTS__] calldata publicInputs)
        private
        pure
        returns (Challenges memory c)
    {
        uint256[] memory words = new uint256[](INPUTS + 22);
__WORDS__        for (uint256 i = 0; i < INPUTS; i++) {
            words[16 + i] = publicInputs[i];
        }
        for (uint256 i = 0; i < 6; i++) {
            words[16 + INPUTS + i] = proof[A + i];
        }
        c.beta = _digest(words);

        words = new uint256[](1);
        words[0] = c.beta;
        c.gamma = _digest(words);

        words = new uint256[](4);
        words[0] = c.beta;
        words[1] = c.gamma;
        words[2] = proof[Z];
        words[3] = proof[Z + 1];
        c.alpha = _digest(words);

        words = new uint256[](7);
        words[0] = c.alpha;
        for (uint256 i = 0; i < 6; i++) {
            words[1 + i] = proof[T1 + i];
        }
        c.xi = _digest(words);

        words[0] = c.xi;
        for (uint256 i = 0; i < 6; i++) {
            words[1 + i] = proof[EVAL_A + i];
        }
        c.v = _digest(words);

        words = new uint256[](4);
        for (uint256 i = 0; i < 4; i++) {
            words[i] = proof[W_XI + i];
        }
        c.u = _digest(words);
    }

    /// @dev L_i(xi) = ROOT**i * (xi**ROWS - 1) / (ROWS * (xi - ROOT**i)). False when xi is one of the
    /// rows, which no one can bring about
    function _evaluate(Challenges memory c, uint256[__INPUTS__] calldata publicInputs)
        private
        view
        returns (bool)
    {
        uint256 xin = c.xi;
        for (uint256 rows = ROWS; rows > 1; rows /= 2) {
            xin = mulmod(xin, xin, R);
        }
        c.xin = xin;
        uint256 vanishing = addmod(xin, R - 1, R);
        uint256 root = 1;
        for (uint256 i = 0; i < INPUTS; i++) {
            (bool found, uint256 inverse) =
                _inverse(mulmod(ROWS, addmod(c.xi, R - root, R), R));
            if (!found) return false;
            uint256 lagrange = mulmod(mulmod(root, vanishing, R), inverse, R);
            if (i == 0) c.l1 = lagrange;
            c.pi = addmod(c.pi, R - mulmod(publicInputs[i], lagrange, R), R);
            root = mulmod(root, ROOT, R);
        }
        return true;
    }

    /// @dev a ** (R - 2), with the precompiled contract 0x05
    function _inverse(uint256 a) private view returns (bool success, uint256 inverse) {
        if (a == 0) return (false, 0);
        uint256[6] memory input = [uint256(32), 32, 32, a, R - 2, R];
        uint256[1] memory result;
        assembly {
            success := staticcall(gas(), 0x05, input, 192, result, 32)
        }
        inverse = result[0];
    }

    /// @dev a b QM + a QL + b QR + c QO + QC
    function _addGates(uint256[2] memory sum, uint256[24] calldata proof)
        private
        view
        returns (bool)
    {
        return _addScaled(sum, QM_X, QM_Y, mulmod(proof[EVAL_A], proof[EVAL_B], R)) &&
            _addScaled(sum, QL_X, QL_Y, proof[EVAL_A]) &&
            _addScaled(sum, QR_X, QR_Y, proof[EVAL_B]) &&
            _addScaled(sum, QO_X, QO_Y, proof[EVAL_C]) &&
            _addScaled(sum, QC_X, QC_Y, 1);
    }

    /// @dev value + beta * other + gamma
    function _factor(uint256 value, uint256 other, Challenges memory c)
        private
        pure
        returns (uint256)
    {
        return addmod(addmod(value, mulmod(c.beta, other, R), R), c.gamma, R);
    }

    /// @dev The parts of the check of the wiring that commitments stand for
    function _addWiring(uint256[2] memory sum, uint256[24] calldata proof, Challenges memory c)
        private
        view
        returns (bool)
    {
        uint256 columns = mulmod(
            mulmod(
                _factor(proof[EVAL_A], c.xi, c),
                _factor(proof[EVAL_B], mulmod(c.xi, K1, R), c),
                R
            ),
            mulmod(_factor(proof[EVAL_C], mulmod(c.xi, K2, R), c), c.alpha, R),
            R
        );
        uint256 first = mulmod(c.l1, mulmod(c.alpha, c.alpha, R), R);
        if (!_addScaled(sum, proof[Z], proof[Z + 1], addmod(addmod(columns, first, R), c.u, R))) {
            return false;
        }
        uint256 wired = mulmod(
            _wired(proof, c),
            mulmod(mulmod(c.alpha, c.beta, R), proof[EVAL_ZW], R),
            R
        );
        return _addScaled(sum, S3_X, S3_Y, _negative(wired));
    }

    /// @dev The factors of the first two columns with their places in the wiring
    function _wired(uint256[24] calldata proof, Challenges memory c) private pure returns (uint256) {
        return mulmod(
            _factor(proof[EVAL_A], proof[EVAL_S1], c),
            _factor(proof[EVAL_B], proof[EVAL_S2], c),
            R
        );
    }

    /// @dev - (xi**ROWS - 1) * (T1 + xi**ROWS T2 + xi**(2 ROWS) T3)
    function _addQuotient(uint256[2] memory sum, uint256[24] calldata proof, Challenges memory c)
        private
        view
        returns (bool)
    {
        uint256 scalar = _negative(addmod(c.xin, R - 1, R));
        for (uint256 i = T1; i <= T3; i += 2) {
            if (!_addScaled(sum, proof[i], proof[i + 1], scalar)) return false;
            scalar = mulmod(scalar, c.xin, R);
        }
        return true;
    }

    /// @dev v A + v**2 B + v**3 C + v**4 S1 + v**5 S2, less the values that are claimed for all of it
    function _addOpenings(uint256[2] memory sum, uint256[24] calldata proof, Challenges memory c)
        private
        view
        returns (bool)
    {
        // The constant part of the linearisation, with the opposite sign
        uint256 value = mulmod(_wired(proof, c), addmod(proof[EVAL_C], c.gamma, R), R);
        value = mulmod(mulmod(value, proof[EVAL_ZW], R), c.alpha, R);
        value = addmod(value, mulmod(c.l1, mulmod(c.alpha, c.alpha, R), R), R);
        value = addmod(value, _negative(c.pi), R);
        value = addmod(value, mulmod(c.u, proof[EVAL_ZW], R), R);

        uint256 scalar = 1;
        for (uint256 i = 0; i < 5; i++) {
            scalar = mulmod(scalar, c.v, R);
            value = addmod(value, mulmod(scalar, proof[EVAL_A + i], R), R);
            (uint256 x, uint256 y) = i < 3
                ? (proof[A + 2 * i], proof[A + 2 * i + 1])
                : i == 3 ? (S1_X, S1_Y) : (S2_X, S2_Y);
            if (!_addScaled(sum, x, y, scalar)) return false;
        }
        // The generator of G1 is (1, 2)
        return _addScaled(sum, 1, 2, _negative(value));
    }

    function _negative(uint256 a) private pure returns (uint256) {
        return a == 0 ? 0 : R - a;
    }

    /// @dev sum += scalar * (x, y)
    function _addScaled(uint256[2] memory sum, uint256 x, uint256 y, uint256 scalar)
        private
        view
        returns (bool success)
    {
        uint256[3] memory product = [x, y, scalar];
        uint256[4] memory addends;
        assembly {
            success := staticcall(gas(), 0x07, product, 96, addends, 64)
        }
        if (!success) return false;
        addends[2] = sum[0];
        addends[3] = sum[1];
        assembly {
            success := staticcall(gas(), 0x06, addends, 128, sum, 64)
        }
    }

    /// @dev e(-left, X2) * e(right, G2) == 1
    function _pairing(uint256[2] memory left, uint256[2] memory right) private view returns (bool) {
        uint256[12] memory pairs = [
            left[0],
            left[1] == 0 ? 0 : P - left[1],
            X2_X1,
            X2_X0,
            X2_Y1,
            X2_Y0,
            right[0],
            right[1],
            G2_X1,
            G2_X0,
            G2_Y1,
            G2_Y0
        ];
        uint256[1] memory result;
        bool success;
        assembly {
            success := staticcall(gas(), 0x08, pairs, 384, result, 32)
        }
        return success && result[0] == 1;
    }
}
