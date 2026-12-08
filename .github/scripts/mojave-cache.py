#!/usr/bin/env python3
"""Preserve Cargo source mtimes only for byte-identical tracked files.
A fresh checkout otherwise invalidates workspace path-dependency fingerprints.
Run restore before compilation; snapshot after a completed compilation attempt,
including failures, to preserve successfully built dependencies.
"""
import hashlib, json, os, pathlib, subprocess, sys
root=pathlib.Path.cwd()
if sys.argv[2:] not in ([], ["--check"]):
    raise SystemExit("Usage: mojave-cache.py restore|save [--check]")
manifest=root/("engine/target/platinum-check/source-mtimes.json" if sys.argv[2:] else "engine/target/mojave-source-mtimes.json")
paths=subprocess.check_output(["git","ls-files","-z"]).split(b"\0")
def digest(p):
    return hashlib.sha256(p.read_bytes()).hexdigest()
mode=sys.argv[1]
if mode=="restore":
    if not manifest.exists():
        print("No source timestamp manifest; normal Cargo invalidation.")
        sys.exit(0)
    old=json.loads(manifest.read_text())
    count=0
    for name, record in old.items():
        p=root/name
        if not p.is_file() or p.is_symlink():continue
        if digest(p)==record[0]:
            os.utime(p,ns=(p.stat().st_atime_ns,int(record[1])))
            count+=1
    print(f"Restored timestamps for {count} byte-identical files.")
elif mode=="save":
    data={}
    for raw in paths:
        if not raw:continue
        name=os.fsdecode(raw)
        p=root/name
        if not p.is_file() or p.is_symlink():continue
        # Only source/build input paths; no generated files or game data.
        if not name.startswith(("engine/","crates/","schemas/","vendor/")):continue
        data[name]=[digest(p),p.stat().st_mtime_ns]
    manifest.parent.mkdir(parents=True,exist_ok=True)
    manifest.write_text(json.dumps(data,separators=(",",":")))
    print(f"Recorded {len(data)} source timestamps.")
else:raise SystemExit("Expected restore or save")
