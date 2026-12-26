    /// @dev The sponge of FIPS 202: absorbs `rate` bytes at a time, pads with `suffix`
    function _hash(bytes memory data) private pure returns (bytes memory out) {
        uint256 rate = __RATE__;
        uint64[25] memory state;
        uint256 position;
        unchecked {
            for (uint256 i = 0; i < data.length; i++) {
                state[position >> 3] ^= uint64(uint8(data[i])) << uint64((position & 7) << 3);
                position++;
                if (position == rate) {
                    _permute(state);
                    position = 0;
                }
            }
            state[position >> 3] ^= uint64(__SUFFIX__) << uint64((position & 7) << 3);
            state[(rate - 1) >> 3] ^= 0x8000000000000000;
            _permute(state);

            out = new bytes(DIGEST_LENGTH);
            position = 0;
            for (uint256 i = 0; i < DIGEST_LENGTH; i++) {
                if (position == rate) {
                    _permute(state);
                    position = 0;
                }
                out[i] = bytes1(uint8(state[position >> 3] >> uint64((position & 7) << 3)));
                position++;
            }
        }
    }

    /// @dev Rotations and targets of the steps rho and pi, along the cycle of pi
    bytes24 private constant ROTATIONS = 0x0103060a0f151c242d37020e1b293808192b3e12273d142c;
    bytes24 private constant TARGETS = 0x0a070b1112030510081518040f17130d0c02140e16090601;

    /// @dev KECCAK-p[1600, 24] of FIPS 202; lane (x, y) is state[x + 5 * y]
    function _permute(uint64[25] memory a) private pure {
        uint64[24] memory constants = [
            0x0000000000000001, 0x0000000000008082, 0x800000000000808a, 0x8000000080008000,
            0x000000000000808b, 0x0000000080000001, 0x8000000080008081, 0x8000000000008009,
            0x000000000000008a, 0x0000000000000088, 0x0000000080008009, 0x000000008000000a,
            0x000000008000808b, 0x800000000000008b, 0x8000000000008089, 0x8000000000008003,
            0x8000000000008002, 0x8000000000000080, 0x000000000000800a, 0x800000008000000a,
            0x8000000080008081, 0x8000000000008080, 0x0000000080000001, 0x8000000080008008
        ];
        uint64[5] memory c;
        unchecked {
            for (uint256 round = 0; round < 24; round++) {
                // theta
                for (uint256 x = 0; x < 5; x++) {
                    c[x] = a[x] ^ a[x + 5] ^ a[x + 10] ^ a[x + 15] ^ a[x + 20];
                }
                for (uint256 x = 0; x < 5; x++) {
                    uint64 right = c[(x + 1) % 5];
                    uint64 d = c[(x + 4) % 5] ^ ((right << 1) | (right >> 63));
                    for (uint256 y = x; y < 25; y += 5) {
                        a[y] ^= d;
                    }
                }
                // rho and pi
                uint64 moved = a[1];
                for (uint256 i = 0; i < 24; i++) {
                    uint256 target = uint8(TARGETS[i]);
                    uint64 bits = uint8(ROTATIONS[i]);
                    uint64 next = a[target];
                    a[target] = (moved << bits) | (moved >> (64 - bits));
                    moved = next;
                }
                // chi
                for (uint256 y = 0; y < 25; y += 5) {
                    for (uint256 x = 0; x < 5; x++) {
                        c[x] = a[y + x];
                    }
                    for (uint256 x = 0; x < 5; x++) {
                        a[y + x] = c[x] ^ (~c[(x + 1) % 5] & c[(x + 2) % 5]);
                    }
                }
                // iota
                a[0] ^= constants[round];
            }
        }
    }
}
