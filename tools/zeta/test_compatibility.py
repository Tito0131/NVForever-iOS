import json
import hashlib
import zlib
from unittest.mock import patch as mock_patch
from pathlib import Path
import struct
import unittest
from unique_mods import build, layout
from patch_companion import records, subs, claw_script, encode_subs
import patch_prisoner

ROOT = Path(__file__).resolve().parents[2]

class UniqueWeaponTests(unittest.TestCase):
    def test_mod_slots_do_not_replace_unique_damage_crit_or_skin(self):
        fields,total = layout(ROOT/'schemas/fnv')
        unique = bytearray([17]*total)
        base = bytearray([29]*total)
        # The unique's existing scope is deliberately retained.
        flags,_ = fields['flags1'];unique[flags] |= 4
        def r(name, fid, data, extra):
            ss=[('EDID',(name+'\0').encode().hex()),('DNAM',data.hex()),('MODL',b'unique.nif\0'.hex()),('WNAM',struct.pack('<I',19).hex()),('DATA',b'unique stats'.hex()),('CRDT',b'unique critical'.hex())]
            return {'sig':'WEAP','id':fid,'edid':name,'sub':ss+extra}
        donor=r('WeapLaserRifle',1,base,[('WMI1',struct.pack('<I',42).hex())])
        special=r('WeapLaserRifleUnique',2,unique,[])
        data,report=build([donor,special],fields,total)
        self.assertEqual(len(report),1)
        weapon=next(raw for sig,fid,raw in records(data) if sig==b'WEAP')
        values=dict(subs(weapon))
        self.assertEqual(values[b'WMI1'],struct.pack('<I',42))
        self.assertEqual(values[b'MODL'],b'unique.nif\0')
        self.assertEqual(values[b'DATA'],b'unique stats')
        self.assertEqual(values[b'CRDT'],b'unique critical')
        allowed=set()
        for kind in ['effect','value_a','value_b']:
            for slot in (1,2,3):
                off,n=fields[f'{kind}_mod{slot}'];allowed.update(range(off,off+n))
                self.assertEqual(values[b'DNAM'][off:off+n],base[off:off+n])
        self.assertTrue(all(values[b'DNAM'][i]==v for i,v in enumerate(unique) if i not in allowed))
        special['sub'].append(('WMI2',struct.pack('<I',43).hex()))
        with self.assertRaises(AssertionError):build([donor,special],fields,total)

    def test_prisoner_patch_changes_only_the_unrelated_npcs_aggression(self):
        def record(sig, fid, items, compress=False):
            raw = encode_subs(items)
            body = struct.pack("<I", len(raw)) + zlib.compress(raw) if compress else raw
            return struct.pack("<4sIIIII", sig, len(body), 0x40000 if compress else 0, fid, 0, 0) + body
        prisoner = patch_prisoner.PRISONER
        placed = patch_prisoner.PLACED
        aidt = bytes([2]) + bytes(range(1, 20))
        npc = record(b"NPC_", prisoner, [(b"EDID", b"DLC05EnclaveOfficer\0"), (b"AIDT", aidt)], True)
        other = record(b"NPC_", 42, [(b"EDID", b"Other\0"), (b"AIDT", aidt)])
        ref = record(b"ACHR", placed, [(b"NAME", struct.pack("<I", prisoner))])
        body = npc + other + ref
        source = struct.pack("<4sI16s", b"GRUP", len(body)+24, bytes(16)) + body
        with mock_patch.object(patch_prisoner, "EXPECTED", hashlib.sha256(source).hexdigest()):
            result = patch_prisoner.patch(source)
        before = {(sig, fid): raw for sig, fid, raw in records(source)}
        after = {(sig, fid): raw for sig, fid, raw in records(result)}
        self.assertEqual([k for k in before if before[k] != after[k]], [(b"NPC_", prisoner)])
        self.assertEqual(dict(subs(after[(b"NPC_", prisoner)]))[b"AIDT"], b"\0" + aidt[1:])

    def test_controller_patch_blocks_and_parameter_lengths_are_complete(self):
        code,source=claw_script([1.,2.,3.],0.)
        p=0;events=[]
        while p<len(code):
            op,size=struct.unpack_from('<HH',code,p)
            body=code[p+4:p+4+size];self.assertEqual(len(body),size)
            if op==0x10:
                event,left=struct.unpack_from('<HI',body);events.append(event)
                stop=p+4+size+left
                self.assertLessEqual(stop,len(code))
                self.assertEqual(code[stop-4:stop],b'\x11\0\0\0')
            p+=4+size
        self.assertEqual(p,len(code));self.assertEqual(events,[2,21,0])
        self.assertIn(b'SetRestrained 1',source)

if __name__=='__main__':unittest.main()
