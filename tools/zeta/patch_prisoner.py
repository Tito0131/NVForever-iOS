#!/usr/bin/env python3
"""Build companion 0.1.6 from verified 0.1.5; no game data in this repository."""
from pathlib import Path
import hashlib
import json
import struct
import sys
import zlib

from patch_companion import records, subs, encode_subs

EXPECTED = "dabb28e2a80f4c3e0d4645d5d461f626953ab88ead815e759f054d3c25de9257"
PRISONER = 0x01007E4A
PLACED = 0x01007E4B


def patch(data):
    assert hashlib.sha256(data).hexdigest() == EXPECTED, "Expected companion 0.1.5"
    before = {(sig, fid): body for sig, fid, body in records(data)}
    target = (b"NPC_", PRISONER)
    items = subs(before[target])
    assert (b"EDID", b"DLC05EnclaveOfficer\0") in items
    refs = [fid for (sig, fid), body in before.items() if sig == b"ACHR"
            and (b"NAME", struct.pack("<I", PRISONER)) in subs(body)]
    assert refs == [PLACED]
    aidt = [v for k, v in items if k == b"AIDT"]
    assert len(aidt) == 1 and len(aidt[0]) == 20 and aidt[0][0] == 2
    wanted = encode_subs([(k, b"\0" + v[1:] if k == b"AIDT" else v)
                         for k, v in items])
    # Only aggression: unaggressive NPCs can still defend themselves. Leave quest
    # timing, guard factions/packages, and authored fight triggers untouched.
    assert len(wanted) == len(before[target])
    assert sum(a != b for a, b in zip(wanted, before[target])) == 1

    def rebuild(begin, end):
        out = bytearray()
        p = begin
        while p < end:
            head = bytearray(data[p:p+24])
            size = struct.unpack_from("<I", head, 4)[0]
            if head[:4] == b"GRUP":
                body = rebuild(p+24, p+size)
                struct.pack_into("<I", head, 4, len(body)+24)
                p += size
            else:
                flags, fid = struct.unpack_from("<II", head, 8)
                body = data[p+24:p+24+size]
                if (bytes(head[:4]), fid) == target:
                    body = wanted
                    if flags & 0x40000:
                        body = struct.pack("<I", len(body)) + zlib.compress(body)
                    struct.pack_into("<I", head, 4, len(body))
                p += size+24
            out += head + body
        assert p == end
        return bytes(out)

    result = rebuild(0, len(data))
    after = {(sig, fid): body for sig, fid, body in records(result)}
    assert before.keys() == after.keys()
    assert [key for key in before if before[key] != after[key]] == [target]
    assert after[target] == wanted
    return result


if __name__ == "__main__":
    source, target = map(Path, sys.argv[1:3])
    result = patch(source.read_bytes())
    target.write_bytes(result)
    print(json.dumps({"record": f"{PRISONER:08X}", "aggression": [2, 0],
                      "changed_records": 1, "sha256": hashlib.sha256(result).hexdigest(),
                      "size": len(result)}, indent=2))
