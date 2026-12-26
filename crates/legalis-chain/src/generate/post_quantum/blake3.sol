    uint32 private constant CHUNK_START = 1;
    uint32 private constant CHUNK_END = 2;
    uint32 private constant PARENT = 4;
    uint32 private constant ROOT = 8;

    /// @dev A compression that is not made yet: the last one also gets the flag ROOT
    struct Node {
        uint32[8] chaining;
        uint32[16] words;
        uint64 counter;
        uint32 length;
        uint32 flags;
    }

    /// @dev The hash mode of the BLAKE3 specification: chunks of 1024 bytes are the leaves of a
    /// binary tree whose left subtrees are complete
    function _hash(bytes memory data) private pure returns (bytes memory out) {
        // A tree of 2^54 chunks has at most 54 left subtrees that wait for their sibling.
        uint32[8][54] memory waiting;
        uint256 depth;
        uint256 chunk;
        unchecked {
            for (; (chunk + 1) * 1024 < data.length; chunk++) {
                uint32[8] memory value = _chaining(_leaf(data, chunk));
                for (uint256 total = chunk + 1; total & 1 == 0; total >>= 1) {
                    depth--;
                    value = _chaining(_parent(waiting[depth], value));
                }
                waiting[depth] = value;
                depth++;
            }
            Node memory node = _leaf(data, chunk);
            while (depth > 0) {
                depth--;
                node = _parent(waiting[depth], _chaining(node));
            }

            out = new bytes(DIGEST_LENGTH);
            node.flags |= ROOT;
            uint32[16] memory words;
            for (uint256 i = 0; i < DIGEST_LENGTH; i++) {
                if (i & 63 == 0) {
                    words = _compress(node.chaining, node.words, uint64(i >> 6), node.length, node.flags);
                }
                out[i] = bytes1(uint8(words[(i & 63) >> 2] >> uint32((i & 3) << 3)));
            }
        }
    }

    function _start() private pure returns (uint32[8] memory) {
        return [
            0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
            0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19
        ];
    }

    /// @dev All blocks of a chunk but the last are compressed here
    function _leaf(bytes memory data, uint256 chunk) private pure returns (Node memory node) {
        unchecked {
            uint256 start = chunk * 1024;
            uint256 end = start + 1024 < data.length ? start + 1024 : data.length;
            node.chaining = _start();
            node.counter = uint64(chunk);
            node.flags = CHUNK_START;
            for (; start + 64 < end; start += 64) {
                node.chaining = _first(
                    _compress(node.chaining, _words(data, start, start + 64), node.counter, 64, node.flags)
                );
                node.flags = 0;
            }
            node.words = _words(data, start, end);
            node.length = uint32(end - start);
            node.flags |= CHUNK_END;
        }
    }

    function _parent(uint32[8] memory left, uint32[8] memory right) private pure returns (Node memory node) {
        node.chaining = _start();
        for (uint256 i = 0; i < 8; i++) {
            node.words[i] = left[i];
            node.words[i + 8] = right[i];
        }
        node.length = 64;
        node.flags = PARENT;
    }

    function _chaining(Node memory node) private pure returns (uint32[8] memory) {
        return _first(_compress(node.chaining, node.words, node.counter, node.length, node.flags));
    }

    function _first(uint32[16] memory words) private pure returns (uint32[8] memory out) {
        for (uint256 i = 0; i < 8; i++) {
            out[i] = words[i];
        }
    }

    /// @dev Little-endian words, zeros after `end`
    function _words(bytes memory data, uint256 start, uint256 end) private pure returns (uint32[16] memory out) {
        unchecked {
            for (uint256 i = 0; start + i < end; i++) {
                out[i >> 2] |= uint32(uint8(data[start + i])) << uint32((i & 3) << 3);
            }
        }
    }

    /// @dev The order in which each round reads the words of the round before
    bytes16 private constant ORDER = 0x0206030a0700040d010b0c05090e0f08;

    function _compress(
        uint32[8] memory chaining,
        uint32[16] memory words,
        uint64 counter,
        uint32 length,
        uint32 flags
    ) private pure returns (uint32[16] memory v) {
        unchecked {
            uint32[8] memory start = _start();
            for (uint256 i = 0; i < 8; i++) {
                v[i] = chaining[i];
            }
            for (uint256 i = 0; i < 4; i++) {
                v[i + 8] = start[i];
            }
            v[12] = uint32(counter);
            v[13] = uint32(counter >> 32);
            v[14] = length;
            v[15] = flags;
            uint32[16] memory m = words;
            for (uint256 round = 0; round < 7; round++) {
                if (round > 0) {
                    uint32[16] memory next;
                    for (uint256 i = 0; i < 16; i++) {
                        next[i] = m[uint8(ORDER[i])];
                    }
                    m = next;
                }
                _mix(v, 0, 4, 8, 12, m[0], m[1]);
                _mix(v, 1, 5, 9, 13, m[2], m[3]);
                _mix(v, 2, 6, 10, 14, m[4], m[5]);
                _mix(v, 3, 7, 11, 15, m[6], m[7]);
                _mix(v, 0, 5, 10, 15, m[8], m[9]);
                _mix(v, 1, 6, 11, 12, m[10], m[11]);
                _mix(v, 2, 7, 8, 13, m[12], m[13]);
                _mix(v, 3, 4, 9, 14, m[14], m[15]);
            }
            for (uint256 i = 0; i < 8; i++) {
                v[i] ^= v[i + 8];
                v[i + 8] ^= chaining[i];
            }
        }
    }

    function _mix(
        uint32[16] memory v,
        uint256 a,
        uint256 b,
        uint256 c,
        uint256 d,
        uint32 x,
        uint32 y
    ) private pure {
        unchecked {
            v[a] = v[a] + v[b] + x;
            v[d] = _rotate(v[d] ^ v[a], 16);
            v[c] = v[c] + v[d];
            v[b] = _rotate(v[b] ^ v[c], 12);
            v[a] = v[a] + v[b] + y;
            v[d] = _rotate(v[d] ^ v[a], 8);
            v[c] = v[c] + v[d];
            v[b] = _rotate(v[b] ^ v[c], 7);
        }
    }

    function _rotate(uint32 word, uint32 bits) private pure returns (uint32) {
        return (word >> bits) | (word << (32 - bits));
    }
}
