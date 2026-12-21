#!/usr/bin/env python3
"""Build companion 0.1.5 from verified 0.1.4; no game data is stored here."""
from pathlib import Path
import hashlib
import json
import math
import re
import struct
import sys
import zlib

EXPECTED = 'b2ed44325577ef8d91e8fee4bdd0c450e8c070cd27838b3697beb88588693266'
GENERATORS = {'DLC05GeneratorCoreSCRIPT', 'DLC05DeathRayGeneratorCoreSCRIPT'}
TARGETS = GENERATORS | {'DLC05ClawNPCScript'}


def subs(data):
    result = []
    p = 0
    while p < len(data):
        assert p + 6 <= len(data)
        name = data[p:p+4]
        size = struct.unpack_from('<H', data, p+4)[0]
        p += 6
        extended = name == b'XXXX'
        if extended:
            assert size == 4
            size = struct.unpack_from('<I', data, p)[0]
            p += 4
            name = data[p:p+4]
            p += 6
        value = data[p:p+size]
        assert len(value) == size
        p += size
        result.append((name, value))
    return result


def encode_subs(items):
    out = bytearray()
    for name, value in items:
        if len(value) > 65535:
            out += b'XXXX\x04\0' + struct.pack('<I', len(value))
            out += name + b'\0\0' + value
        else:
            out += name + struct.pack('<H', len(value)) + value
    return bytes(out)


def stmt(op, body=b''):
    return struct.pack('<HH', op, len(body)) + body


def block(event, body):
    body += stmt(0x11)
    return stmt(0x10, struct.pack('<HI', event, len(body))) + body


def claw_script(position, angle):
    setup = stmt(0x1017) + stmt(0x10F3, struct.pack('<Hci', 1, b'n', 1))
    lines = ['StopCombat', 'SetRestrained 1']
    for axis, value in zip('XYZ', position):
        setup += stmt(0x1007, struct.pack('<Hcc d', 2, axis.encode(), b'z', value))
        lines.append(f'SetPos {axis} {value!r}')
    setup += stmt(0x1009, struct.pack('<Hcc d', 2, b'Z', b'z', angle))
    lines.append(f'SetAngle Z {angle!r}')
    # OnLoad anchors a displaced controller at its authored animation marker.
    # GameMode keeps it restrained
    # in existing saves; scripted furniture idles remain available.
    # OnActivate has an optional parameter count, unlike OnLoad / GameMode.
    # The parameter count belongs to the Begin body, not to its statements.
    code = stmt(0x1D) + stmt(0x10, struct.pack('<HIH', 2, 8, 0)) + stmt(0x1E) + stmt(0x11)
    code += block(0x15, setup)
    code += block(0, stmt(0x10F3, struct.pack('<Hci', 1, b'n', 1)))
    source = 'ScriptName DLC05ClawNPCScript\r\n\r\nBegin OnActivate\r\n\tReturn\r\nEnd\r\n\r\n'
    source += 'Begin OnLoad\r\n' + ''.join('\t'+line+'\r\n' for line in lines) + 'End\r\n\r\n'
    source += 'Begin GameMode\r\n\tSetRestrained 1\r\nEnd\r\n'
    return code, source.encode('cp1252')


def records(data, begin=0, end=None):
    end = len(data) if end is None else end
    p = begin
    while p < end:
        assert p + 24 <= end
        sig = data[p:p+4]
        size = struct.unpack_from('<I', data, p+4)[0]
        if sig == b'GRUP':
            assert size >= 24 and p+size <= end
            yield from records(data, p+24, p+size)
            p += size
        else:
            assert p+24+size <= end
            flags, fid = struct.unpack_from('<II', data, p+8)
            body = data[p+24:p+24+size]
            if flags & 0x40000:
                raw = zlib.decompress(body[4:])
                assert len(raw) == struct.unpack_from('<I', body)[0]
                body = raw
            yield sig, fid, body
            p += 24+size
    assert p == end


def patch(data):
    assert hashlib.sha256(data).hexdigest() == EXPECTED, 'Expected companion 0.1.4'
    all_records = list(records(data))
    placed = next(body for _, fid, body in all_records if fid == 0x01006867)
    at = next(v for k,v in subs(placed) if k == b'DATA')
    position = struct.unpack_from('<3f', at)
    angle = math.degrees(struct.unpack_from('<f', at, 20)[0])
    updated = {}
    report = []
    for sig, fid, body in all_records:
        if sig != b'SCPT':
            continue
        items = subs(body)
        name = next((v.rstrip(b'\0').decode('cp1252') for k,v in items if k == b'EDID'), '')
        if name not in TARGETS:
            continue
        if name in GENERATORS:
            slot = None
            for k,v in items:
                if k == b'SLSD':
                    current = struct.unpack_from('<I', v)[0]
                if k == b'SCVR' and v.rstrip(b'\0').lower() == b'overheatstage':
                    slot = current
            assert slot is not None
            old = b' s'+struct.pack('<H', slot)+b' 3 =='
            new = old[:-2]+b'>='
            rewritten = []
            for k,v in items:
                if k == b'SCDA':
                    assert v.count(old) == 2, (name, v.count(old))
                    v = v.replace(old, new)
                elif k == b'SCTX':
                    v, count = re.subn(rb'(?i)(overheatStage\s*)==(?=\s*3\b)', rb'\1>=', v)
                    assert count == 2, (name, count)
                rewritten.append((k,v))
        else:
            code, source = claw_script(position, angle)
            rewritten = []
            for k,v in items:
                if k == b'SCDA': v = code
                elif k == b'SCTX': v = source
                elif k == b'SCHR':
                    v = bytearray(v)
                    struct.pack_into('<I', v, 8, len(code))
                    v = bytes(v)
                rewritten.append((k,v))
        updated[fid] = encode_subs(rewritten)
        report.append({'form_id':f'{fid:08X}', 'script':name})
    assert len(updated) == 3

    def rebuild(begin, end):
        out = bytearray()
        p = begin
        while p < end:
            head = bytearray(data[p:p+24])
            size = struct.unpack_from('<I', head, 4)[0]
            if head[:4] == b'GRUP':
                body = rebuild(p+24, p+size)
                struct.pack_into('<I', head, 4, len(body)+24)
                p += size
            else:
                flags,fid = struct.unpack_from('<II', head, 8)
                body = data[p+24:p+24+size]
                if fid in updated:
                    body = updated[fid]
                    if flags & 0x40000: body = struct.pack('<I',len(body))+zlib.compress(body)
                    struct.pack_into('<I',head,4,len(body))
                p += size+24
            out += head+body
        assert p == end
        return bytes(out)
    result = rebuild(0,len(data))
    before = {(sig,fid):body for sig,fid,body in all_records}
    after = {(sig,fid):body for sig,fid,body in records(result)}
    assert before.keys() == after.keys()
    changes = [fid for (sig,fid),body in before.items() if body != after[(sig,fid)]]
    assert set(changes) == set(updated)
    return result, report


if __name__ == '__main__':
    source,target = map(Path,sys.argv[1:3])
    result,report = patch(source.read_bytes())
    target.write_bytes(result)
    print(json.dumps({'changes':report,'size':len(result),'sha256':hashlib.sha256(result).hexdigest()},indent=2))
