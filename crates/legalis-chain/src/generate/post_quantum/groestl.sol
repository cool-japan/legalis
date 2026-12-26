    /// @dev Groestl as submitted to the final round of the SHA-3 competition.
    /// A column of the matrix of 8 rows is a uint64, the byte of its first row the highest one
    function _hash(bytes memory data) private pure returns (bytes memory out) {
        uint64[256] memory table = _table(0x0207050305040302, 0x11b);
        uint256 size = DIGEST_LENGTH > 32 ? 128 : 64;
        uint64[] memory state = new uint64[](size / 8);
        state[size / 8 - 1] = uint64(DIGEST_LENGTH * 8);
        // A bit 1, zeros, and the number of blocks in 8 bytes
        uint256 blocks = (data.length + 9 + size - 1) / size;
        bytes memory text = abi.encodePacked(
            data, bytes1(0x80), new bytes(blocks * size - data.length - 9), uint64(blocks)
        );
        unchecked {
            for (uint256 at = 0; at < text.length; at += size) {
                _compress(state, text, at, table);
            }
            uint64[] memory last = _permute(state, false, table);
            out = new bytes(DIGEST_LENGTH);
            for (uint256 i = 0; i < DIGEST_LENGTH; i++) {
                uint256 from = size - DIGEST_LENGTH + i;
                out[i] = bytes1(uint8((last[from / 8] ^ state[from / 8]) >> (56 - 8 * (from % 8))));
            }
        }
    }

    function _compress(uint64[] memory state, bytes memory text, uint256 at, uint64[256] memory table) private pure {
        uint64[] memory p = new uint64[](state.length);
        uint64[] memory q = new uint64[](state.length);
        unchecked {
            for (uint256 i = 0; i < p.length; i++) {
                uint64 column;
                for (uint256 j = 0; j < 8; j++) {
                    column = (column << 8) | uint8(text[at + 8 * i + j]);
                }
                q[i] = column;
                p[i] = column ^ state[i];
            }
            p = _permute(p, false, table);
            q = _permute(q, true, table);
            for (uint256 i = 0; i < p.length; i++) {
                state[i] ^= p[i] ^ q[i];
            }
        }
    }

    /// @dev The permutations P and Q: 10 rounds with 8 columns, 14 with 16. Leaves `a` as it is
    function _permute(uint64[] memory a, bool isQ, uint64[256] memory table) private pure returns (uint64[] memory) {
        // By how many columns the byte of each row is moved to the left
        bytes8 shifts = a.length == 8
            ? (isQ ? bytes8(0x0103050700020406) : bytes8(0x0001020304050607))
            : (isQ ? bytes8(0x0103050b00020406) : bytes8(0x000102030405060b));
        uint256 rounds = a.length == 8 ? 10 : 14;
        unchecked {
            for (uint256 round = 0; round < rounds; round++) {
                uint64[] memory keyed = new uint64[](a.length);
                for (uint256 i = 0; i < a.length; i++) {
                    uint64 constants = uint64((i << 4) ^ round);
                    keyed[i] = a[i] ^ (isQ ? ~constants : constants << 56);
                }
                a = _mix(keyed, shifts, table);
            }
        }
        return a;
    }

    /// @dev S-box, rows moved by `shifts`, columns multiplied by the circulant matrix
    function _mix(uint64[] memory a, bytes8 shifts, uint64[256] memory table)
        private
        pure
        returns (uint64[] memory b)
    {
        b = new uint64[](a.length);
        unchecked {
            for (uint256 i = 0; i < a.length; i++) {
                uint64 column;
                for (uint64 k = 0; k < 8; k++) {
                    uint64 entry = table[(a[(i + uint8(shifts[k])) % a.length] >> (56 - 8 * k)) & 0xff];
                    column ^= (entry >> (8 * k)) | (entry << (64 - 8 * k));
                }
                b[i] = column;
            }
        }
    }

    /// @dev The S-box of AES, which Groestl uses
    bytes private constant S_BOX =
        hex"637c777bf26b6fc53001672bfed7ab76ca82c97dfa5947f0add4a2af9ca472c0"
        hex"b7fd9326363ff7cc34a5e5f171d8311504c723c31896059a071280e2eb27b275"
        hex"09832c1a1b6e5aa0523bd6b329e32f8453d100ed20fcb15b6acbbe394a4c58cf"
        hex"d0efaafb434d338545f9027f503c9fa851a3408f929d38f5bcb6da2110fff3d2"
        hex"cd0c13ec5f974417c4a77e3d645d197360814fdc222a908846eeb814de5e0bdb"
        hex"e0323a0a4906245cc2d3ac629195e479e7c8376d8dd54ea96c56f4ea657aae08"
        hex"ba78252e1ca6b4c6e8dd741f4bbd8b8a703eb5664803f60e613557b986c11d9e"
        hex"e1f8981169d98e949b1e87e9ce5528df8ca1890dbfe6426841992d0fb054bb16";

    /// @dev What a byte adds to the eight bytes of a column: its image under the S-box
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
