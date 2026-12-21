#!/usr/bin/env python3
"""Create a separate base-game unique-weapon mod compatibility plugin.
Input is the user's extracted WEAP/STAT/TXST record inventory, never distributed here.
Unique models, base stats and critical effects remain unchanged.
"""
import json
from pathlib import Path
import struct
import sys
from patch_companion import encode_subs


def layout(root):
    types = {}
    for p in Path(root).glob('*.json'):
        types.update(json.loads(p.read_text()).get('types', {}))
    def size(t):
        if isinstance(t,str):
            if t in {'u8','i8'}: return 1
            if t in {'u16','i16'}: return 2
            if t in {'u32','i32','f32','formid'}: return 4
            return size(types[t])
        if 'enum' in t: return size(t['enum'])
        if 'flags' in t: return size(t['flags'])
        if 'array' in t: return size(t['array'])*t['count']
        return sum(size(f['type']) for f in t['struct'])
    result = {}; offset = 0
    for f in types['WeaponDNAM']['struct']:
        n=size(f['type']);result[f['name']]=(offset,n);offset+=n
    return result,offset


def record(sig, fid, body):
    return struct.pack('<4sIIIIHH',sig,len(body),0,fid,0,15,0)+body


def build(records, fields, dnam_size):
    weapons = {r['edid'].lower():r for r in records if r['sig']=='WEAP'}
    changed=[];raw=[]
    for name,r in sorted(weapons.items()):
        if not name.endswith('unique'): continue
        candidates=[name[:-6],name[:-6].replace('weapnv','weap',1)]
        base=next((weapons[n] for n in candidates if n in weapons),None)
        if not base: continue
        own=[(k.encode(),bytes.fromhex(v)) for k,v in r['sub']]
        counterpart=dict((k.encode(),bytes.fromhex(v)) for k,v in base['sub'])
        own_map=dict(own)
        if any(own_map.get(f'WMI{k}'.encode(),b'\0'*4)!=b'\0'*4 for k in (1,2,3)):continue
        slots=[f'WMI{k}'.encode() for k in (1,2,3) if counterpart.get(f'WMI{k}'.encode(),b'\0'*4)!=b'\0'*4]
        if not slots:continue
        dnam=bytearray(own_map[b'DNAM']);original=bytes(dnam)
        if len(dnam)<dnam_size:dnam.extend(b'\0'*(dnam_size-len(dnam)))
        source=counterpart[b'DNAM']
        touched=set()
        for key in [f'{kind}_mod{k}' for kind in ['effect','value_a','value_b'] for k in (1,2,3)]:
            off,n=fields[key];assert off+n<=len(source)
            dnam[off:off+n]=source[off:off+n];touched.update(range(off,off+n))
        # Inherit the functional scope overlay only when the counterpart supplies
        # it via a mod and the unique does not already have an authored scope.
        f1,_=fields['flags1'];f2,_=fields['flags2']
        own_scoped=bool(dnam[f1]&4)
        source_flags2=struct.unpack_from('<I',source,f2)[0]
        scoped_mod=bool(source[f1]&4 and source_flags2&(1<<13)) and not own_scoped
        if scoped_mod:
            dnam[f1]|=4;touched.add(f1)
            struct.pack_into('<I',dnam,f2,struct.unpack_from('<I',dnam,f2)[0]|(1<<13));touched.update(range(f2,f2+4))
        out=[]
        for k,v in own:
            if k.startswith(b'WMI') and k in [b'WMI1',b'WMI2',b'WMI3']:continue
            out.append((k,bytes(dnam) if k==b'DNAM' else v))
        out.extend((k,counterpart[k]) for k in slots)
        if scoped_mod and b'MOD3' not in own_map and b'MOD3' in counterpart:
            out.extend((k,counterpart[k]) for k in [b'MOD3',b'MO3B',b'MO3T',b'MO3S',b'EFSD'] if k in counterpart and k not in own_map)
        for i,b in enumerate(original):assert i in touched or dnam[i]==b
        result=dict(out)
        for k in [b'MODL',b'MOD4',b'WNAM',b'MODS',b'MO4S',b'DATA',b'CRDT',b'EITM']:
            assert result.get(k)==own_map.get(k),(r['edid'],k)
        raw.append(record(b'WEAP',r['id'],encode_subs(out)))
        changed.append({'unique':r['edid'],'counterpart':base['edid'],'form_id':f"{r['id']:08X}",'slots':[k.decode() for k in slots]})
    assert changed
    header=encode_subs([(b'HEDR',struct.pack('<fII',1.34,len(raw),0x800)),(b'CNAM',b'NVForever compatibility\0'),(b'SNAM',b'Regular-counterpart mod slots for unique weapons; preserves unique appearance and base statistics.\0'),(b'MAST',b'FalloutNV.esm\0'),(b'DATA',b'\0'*8)])
    group=b''.join(raw)
    return record(b'TES4',0,header)+struct.pack('<4sI4sI8s',b'GRUP',24+len(group),b'WEAP',0,b'\0'*8)+group,changed

if __name__=='__main__':
    fields,total=layout(sys.argv[2])
    data,changed=build(json.loads(Path(sys.argv[1]).read_text()),fields,total)
    Path(sys.argv[3]).write_bytes(data)
    print(json.dumps(changed,indent=2))
