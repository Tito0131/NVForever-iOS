#!/usr/bin/env python3
"""Patch companion 0.1.3's vent timer; keep source and compiled code consistent.

Usage: patch_sally_vent.py INPUT.esm OUTPUT.esm
Only the named SCPT record may change. No game assets are distributed here.
"""
import hashlib
from pathlib import Path
import struct
import sys
import zlib

EXPECTED = 'e572505c6b09b134b4c1e22008315a5265e3299d3f0126a5bd7c08b9f8b86b82'
TARGET = b'DLC05MZ1QuestScript\0'
OLD_CODE = b'X\x9f\x10\x00\x00 2 =='
NEW_CODE = b'X\x9f\x10\x00\x00 2 >='
OLD_SOURCE = b'DLC05SallyRef.GetSitting == 2'
NEW_SOURCE = b'DLC05SallyRef.GetSitting >= 2'


def patch(data):
    changed = []

    def walk(begin, end):
        out = bytearray()
        p = begin
        while p < end:
            assert p + 24 <= end, 'truncated header'
            head = bytearray(data[p:p + 24])
            sig = head[:4]
            size = struct.unpack_from('<I', head, 4)[0]
            if sig == b'GRUP':
                assert size >= 24 and p + size <= end, 'invalid group'
                body = walk(p + 24, p + size)
                struct.pack_into('<I', head, 4, 24 + len(body))
                out += head + body
                p += size
                continue
            assert p + 24 + size <= end, 'truncated record'
            body = data[p + 24:p + 24 + size]
            flags = struct.unpack_from('<I', head, 8)[0]
            decoded = zlib.decompress(body[4:]) if flags & 0x40000 else body
            if sig == b'SCPT' and TARGET in decoded:
                q = 0
                result = bytearray()
                hits = []
                while q < len(decoded):
                    kind = decoded[q:q + 4]
                    length = struct.unpack_from('<H', decoded, q + 4)[0]
                    payload = decoded[q + 6:q + 6 + length]
                    assert len(payload) == length
                    if kind == b'SCDA':
                        assert payload.count(OLD_CODE) == 1, 'unexpected compiled timer condition'
                        payload = payload.replace(OLD_CODE, NEW_CODE)
                        hits.append(kind)
                    elif kind == b'SCTX':
                        assert payload.count(OLD_SOURCE) == 1, 'unexpected timer source'
                        payload = payload.replace(OLD_SOURCE, NEW_SOURCE)
                        hits.append(kind)
                    result += kind + struct.pack('<H', len(payload)) + payload
                    q += 6 + length
                assert sorted(hits) == [b'SCDA', b'SCTX']
                decoded = bytes(result)
                body = struct.pack('<I', len(decoded)) + zlib.compress(decoded) if flags & 0x40000 else decoded
                struct.pack_into('<I', head, 4, len(body))
                changed.append(struct.unpack_from('<I', head, 12)[0])
            out += head + body
            p += 24 + size
        assert p == end
        return bytes(out)

    result = walk(0, len(data))
    assert len(changed) == 1, changed
    return result, changed


if __name__ == '__main__':
    source, target = map(Path, sys.argv[1:3])
    original = source.read_bytes()
    assert hashlib.sha256(original).hexdigest() == EXPECTED, "Expected companion 0.1.3; refusing another revision"
    result, changed = patch(original)
    target.write_bytes(result)
    print('Changed SCPT:', ', '.join(f'{i:08X}' for i in changed))
    print('SHA256:', hashlib.sha256(result).hexdigest())
