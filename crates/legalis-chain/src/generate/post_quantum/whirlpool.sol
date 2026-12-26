    /// @dev Whirlpool of ISO/IEC 10118-3: 512 bits of state, chained after Miyaguchi and Preneel.
    /// A row of the matrix of 8 times 8 bytes is a uint64, its first byte the highest one
    function _hash(bytes memory data) private pure returns (bytes memory out) {
        uint64[256] memory table = _table(0x0101040108050209, 0x11d);
        uint64[8] memory state;
        // A bit 1, zeros, and the number of bits in 32 bytes
        uint256 blocks = (data.length + 33 + 63) / 64;
        bytes memory text = abi.encodePacked(
            data, bytes1(0x80), new bytes(blocks * 64 - data.length - 33), data.length * 8
        );
        unchecked {
            for (uint256 at = 0; at < text.length; at += 64) {
                _compress(state, text, at, table);
            }
        }
        out = abi.encodePacked(_four(state, 0), _four(state, 4));
    }

    function _four(uint64[8] memory state, uint256 at) private pure returns (uint256) {
        return (uint256(state[at]) << 192) | (uint256(state[at + 1]) << 128)
            | (uint256(state[at + 2]) << 64) | uint256(state[at + 3]);
    }

    function _compress(uint64[8] memory state, bytes memory text, uint256 at, uint64[256] memory table) private pure {
        uint64[8] memory key;
        uint64[8] memory cipher;
        bytes memory box = S_BOX;
        unchecked {
            for (uint256 i = 0; i < 8; i++) {
                uint64 row;
                for (uint256 j = 0; j < 8; j++) {
                    row = (row << 8) | uint8(text[at + 8 * i + j]);
                }
                key[i] = state[i];
                cipher[i] = row ^ state[i];
                state[i] ^= row;
            }
            for (uint256 round = 0; round < 10; round++) {
                key = _mix(key, table);
                // The constants of the rounds are the S-box from its beginning
                uint64 constants;
                for (uint256 j = 0; j < 8; j++) {
                    constants = (constants << 8) | uint8(box[8 * round + j]);
                }
                key[0] ^= constants;
                cipher = _mix(cipher, table);
                for (uint256 i = 0; i < 8; i++) {
                    cipher[i] ^= key[i];
                }
            }
            for (uint256 i = 0; i < 8; i++) {
                state[i] ^= cipher[i];
            }
        }
    }

    /// @dev S-box, column k moved down by k rows, rows multiplied by the circulant matrix
    function _mix(uint64[8] memory a, uint64[256] memory table) private pure returns (uint64[8] memory b) {
        unchecked {
            for (uint256 i = 0; i < 8; i++) {
                uint64 row = table[a[i] >> 56];
                for (uint64 k = 1; k < 8; k++) {
                    uint64 entry = table[(a[(i + 8 - k) & 7] >> (56 - 8 * k)) & 0xff];
                    row ^= (entry >> (8 * k)) | (entry << (64 - 8 * k));
                }
                b[i] = row;
            }
        }
    }

    /// @dev The S-box of Whirlpool
    bytes private constant S_BOX =
        hex"1823c6e887b8014f36a6d2f5796f915260bc9b8ea30c7b351de0d7c22e4bfe57"
        hex"157737e59ff04ada58c9290ab1a06b85bd5d10f4cb3e0567e427418ba77d95d8"
        hex"fbee7c66dd17479eca2dbf07ad5a83336302aa71c81949d9f2e35b889a2632b0"
        hex"e90fd580becd3448ff7a905f20681aaeb454932264f173124008c3ecdba18d3d"
        hex"9700cf2b7682d61bb5af6a5045f330ef3f55a2ea65ba2fc0de1cfd4d9275068a"
        hex"b2e60e1f62d4a896f9c525598472394c5e78388cd1a5e261b3219c1e43c7fc04"
        hex"51996d0dfadf7e243babce118f4eb7eb3c8194f7b9132cd3e76ec40356447fa9"
        hex"2abbc153dc0b9d6c3174f646ac8914e1163a690970b6d0edcc4298a4285cf886";

    /// @dev What a byte adds to the eight bytes of a row: its image under the S-box
    /// times each number of `factors`, in GF(2^8) with the polynomial `polynomial`.
    /// The byte of position k adds the same, turned by k bytes.
    function _table(uint64 factors, uint256 polynomial) private pure returns (uint64[256] memory table) {
        bytes memory box = S_BOX;
        unchecked {
            for (uint256 x = 0; x < 256; x++) {
                uint256 multiple = uint8(box[x]);
                uint256 entry;
                // The factors are below 16
                for (uint64 bit = 0; bit < 4; bit++) {
                    entry ^= multiple * ((factors >> bit) & 0x0101010101010101);
                    multiple <<= 1;
                    if (multiple > 255) {
                        multiple ^= polynomial;
                    }
                }
                table[x] = uint64(entry);
            }
        }
    }
}
