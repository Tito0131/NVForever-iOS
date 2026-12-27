#!/usr/bin/env python3
"""Port supplied Zeta skins onto converted weapon records; no game data included.
The input asset directory contains user-owned Zeta weapon meshes extracted from BSA.
"""
import argparse, hashlib, json, struct, zipfile
from pathlib import Path
from patch_companion import records, subs, encode_subs
from unique_mods import record

class Nif:
    def __init__(self, data):
        self.data=data; self.p=data.index(b'\n')+1
        assert self.u32()==0x14020007
        assert self.take(1)==b'\x01'
        user=self.u32(); count=self.u32(); assert user>=3
        bs=self.u32(); assert bs<103
        for _ in range(3): self.take(self.take(1)[0])
        types=[self.string() for _ in range(self.u16())]
        ids=[self.u16() for _ in range(count)]
        self.sizes_at=self.p; sizes=[self.u32() for _ in range(count)]
        n=self.u32(); self.u32(); self.strings=[self.string() for _ in range(n)]
        self.take(4*self.u32()); self.header=data[:self.p]
        self.blocks=[(types[i&0x7fff],self.take(s)) for i,s in zip(ids,sizes)]
        self.footer=data[self.p:]; roots=self.u32(); self.take(roots*4); assert self.p==len(data)
    def take(self,n):
        v=self.data[self.p:self.p+n]; assert len(v)==n;self.p+=n;return v
    def u32(self):return struct.unpack('<I',self.take(4))[0]
    def u16(self):return struct.unpack('<H',self.take(2))[0]
    def string(self):return self.take(self.u32())
    def texture_paths(self):
        out=[]
        for typ,b in self.blocks:
            if typ==b'BSShaderTextureSet':out.extend(texture_strings(b))
        return out
    def rewrite(self, transform):
        blocks=[];changes=[]
        for typ,b in self.blocks:
            if typ==b'BSShaderTextureSet':
                old=texture_strings(b);new=[transform(x) for x in old]
                changes.extend((a.decode(),v.decode()) for a,v in zip(old,new) if a!=v)
                b=struct.pack('<I',len(new))+b''.join(struct.pack('<I',len(x))+x for x in new)
            blocks.append(b)
        header=bytearray(self.header)
        for i,b in enumerate(blocks):struct.pack_into('<I',header,self.sizes_at+i*4,len(b))
        result=bytes(header)+b''.join(blocks)+self.footer
        check=Nif(result);assert len(check.blocks)==len(self.blocks)
        for (typ,old),(_,new) in zip(self.blocks,check.blocks):
            if typ!=b'BSShaderTextureSet':assert old==new
        return result,changes

def texture_strings(b):
    p=4;out=[]
    for _ in range(struct.unpack_from('<I',b)[0]):
        n=struct.unpack_from('<I',b,p)[0];p+=4;out.append(b[p:p+n]);p+=n
    assert p==len(b);return out

def norm(p):return p.replace('\\','/').lower().rstrip('\0')
def z(s):return s.encode()+b'\0'

def build(zeta, mod, assets, output):
    source=list(records(zeta.read_bytes()))
    index={fid:(sig,items) for sig,fid,body in source for items in [subs(body)]}
    original_mod=list(records(next(mod.glob('*.esp')).read_bytes()))
    own={norm(str(p.relative_to(mod))):p for p in mod.rglob('*') if p.is_file()}
    # Only Zeta weapons; Firelance belongs to Fallout3.esm, absent from this conversion.
    targets=[(fid,dict(subs(body))) for sig,fid,body in original_mod if sig==b'WEAP' and fid>>24==5]
    groups={b'STAT':[],b'WEAP':[]};files={};report=[];next_id=0x02000800
    replacement={
      'dlc05weaprifleunique':('dlc05alienrifle','dlc05destablizer','dlc051stpersondestablizer'),
      'dlc05weappistolunique':('dlc05alienpistol','dlc05pulverizer','dlc051stpersonpulverizer'),
      'dlc05weaprobotcannonunique':('dlc05blastergun','dronecannonexb','dronecannonexb1stperson'),
      'dlc05weapcaptainssidearm':('dlc05alienblaster','dlc05captainblaster','dlc051stpersoncaptainblaster'),
    }
    for old_id,visual in targets:
        fid=0x01000000|(old_id&0xffffff);sig,base=index[fid];assert sig==b'WEAP'
        d=dict(base);edid=d[b'EDID'].rstrip(b'\0').decode();key=edid.lower()
        assert d[b'EDID'].lower()==visual[b'EDID'].lower()
        # Keep Zeta's animated revolver and clean blaster; the FO3 custom versions
        # rely on Iron Sights Plus/UFO3P. MPLX's self-contained geometry is supplied.
        model=norm(d[b'MODL'].decode())
        if key=='dlc05weapuniqueplasmapistol':
            mesh=own['meshes/'+norm(visual[b'MODL'].decode())].read_bytes()
        else:mesh=(assets/'meshes'/model).read_bytes()
        nif=Nif(mesh);slug=f'{fid&0xffffff:06x}';models=[];changed=[]
        for fp in (False,True):
            def transform(raw):
                if not raw:return raw
                path=norm(raw.decode());name=path.rsplit('/',1)[-1];folder=path.rsplit('/',1)[0]
                if key in replacement:
                    old,world,first=replacement[key]
                    if name==old+'.dds':name=(first if fp else world)+'.dds'
                    elif fp and name.startswith(old):
                        first_name=name.replace(old,'dlc051stperson'+old[5:],1)
                        if folder+'/'+first_name in own:name=first_name
                elif key=='dlc05weappaulsonsrevolver':
                    if name in ['magnumpistol.dds','magnumpistol_n.dds','magnumpistol_m.dds']:
                        name=name.replace('magnumpistol',('1stperson' if fp else '')+'Paulsenpistol').lower()
                        folder='textures/dlc05/weapons/1handpistol'
                elif key=='dlc05weapuniqueplasmapistol':
                    if 'mplx' in name or name.startswith('plasmapistolironsights'):
                        suffix='_n' if name.endswith('_n.dds') else '_g' if name.endswith('_g.dds') else ''
                        name=('1stperson' if fp else '')+'mplx'+suffix+'.dds'
                        folder='textures/dlc05/weapons/1handpistol'
                candidate=folder+'/'+name
                if candidate in own:
                    dest='textures/nvf_zeta_uniques/'+candidate[len('textures/'):]
                    files.setdefault(dest,own[candidate].read_bytes())
                    return dest.replace('/','\\').encode()
                # Unchanged vanilla/Zeta effects remain dependencies of the installed game.
                assert candidate==path,(edid,path,candidate)
                return raw
            data,changes=nif.rewrite(transform);assert changes,(edid,fp)
            meshpath=f'nvf_zeta_uniques/{slug}{"_1st" if fp else ""}.nif'
            files['meshes/'+meshpath]=data;models.append(meshpath);changed.extend(changes)
        stat_id=next_id;next_id+=1
        # Dedicated first-person STAT avoids recoloring ordinary weapons that shared WNAM.
        stat=[(b'EDID',z('NVFZetaUnique1st'+slug)),(b'OBND',d.get(b'OBND',b'\0'*12)),(b'MODL',z(models[1].replace('/','\\')))]
        groups[b'STAT'].append(record(b'STAT',stat_id,encode_subs(stat)))
        appearance={b'MODL',b'MODB',b'MODT',b'MODS',b'WNAM'}
        out=[]
        for k,v in base:
            if k==b'MODL':out.append((k,z(models[0].replace('/','\\'))))
            elif k==b'WNAM':out.append((k,struct.pack('<I',stat_id)))
            elif k not in appearance:out.append((k,v))
        # Byte-for-byte preservation of every gameplay subrecord, including DNAM,
        # ammo, effects, sounds, damage, projectile and existing mod slots.
        assert [(k,v) for k,v in out if k not in appearance]==[(k,v) for k,v in base if k not in appearance]
        groups[b'WEAP'].append(record(b'WEAP',fid,encode_subs(out)))
        report.append({'weapon':d[b'FULL'].rstrip(b'\0').decode(),'form':f'{fid:08X}','changed_texture_references':len(changed),'skill':struct.unpack_from('<i',d[b'DNAM'],104)[0]})
    assert len(report)==6
    header=[(b'HEDR',struct.pack('<fII',1.34,12,next_id&0xffffff)),(b'CNAM',z('NVForever compatibility port')),(b'MAST',z('FalloutNV.esm')),(b'DATA',b'\0'*8),(b'MAST',z('Zeta.esm')),(b'DATA',b'\0'*8)]
    plugin=record(b'TES4',0,encode_subs(header))
    for sig,rs in groups.items():
        b=b''.join(rs);plugin+=struct.pack('<4sI4sI8s',b'GRUP',len(b)+24,sig,0,b'\0'*8)+b
    assert len(list(records(plugin)))==13
    files['Zeta-Unique-Reskins.esp']=plugin
    files['README.txt']=('Zeta Unique Reskins - NVForever 0.1.0\n\nImport this ZIP into the mods manager. Enable Zeta-Unique-Reskins.esp AFTER Zeta.esm and any Zeta weapon overrides, then fully restart. Do not enable the original Fallout 3 Zeta unique weapons.esp. Keep existing Zeta archives installed.\n\nIncludes first- and third-person skins for Destabilizer, Atomic Pulverizer, Captain\'s Sidearm, MPLX Novasurge, Paulson\'s Revolver and Drone Cannon Ex-B. Firelance is omitted because it belongs to Fallout3.esm and has no verified counterpart in this Zeta conversion.\n\nUses the existing Zeta animated meshes except supplied MPLX geometry. Iron Sights Plus additions are not imported. Dedicated mesh/texture paths and first-person records prevent changes to ordinary weapons. All weapon gameplay subrecords are preserved from the converted Zeta. This package does not fix the separately investigated skill/perk damage issue.\n\nValidated structurally and for reference isolation; rendering and animations still require testing on the iPhone.\n').encode()
    files['validation.json']=json.dumps({'weapons':report,'masters':['FalloutNV.esm','Zeta.esm'],'gameplay_preserved':True,'device_tested':False},indent=2).encode()
    with zipfile.ZipFile(output,'w',zipfile.ZIP_DEFLATED,6) as archive:
        for name,data in sorted(files.items()):archive.writestr(name,data)
    with zipfile.ZipFile(output) as archive:assert archive.testzip() is None
    print(json.dumps(report,indent=2));print('ZIP bytes',output.stat().st_size)

if __name__=='__main__':
    p=argparse.ArgumentParser();p.add_argument('zeta',type=Path);p.add_argument('mod',type=Path);p.add_argument('assets',type=Path);p.add_argument('output',type=Path);a=p.parse_args();build(a.zeta,a.mod,a.assets,a.output)
