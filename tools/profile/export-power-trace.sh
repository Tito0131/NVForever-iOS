#!/usr/bin/env bash
# Local/private export only. Never run against personal data in a public CI job.
set -euo pipefail
if [[ $# != 2 ]]; then echo "Usage: bash $0 input.aar /private/output-dir" >&2; exit 2; fi
[[ "$(uname -s)" == Darwin ]] || { echo "macOS with Xcode required" >&2; exit 2; }
input="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
[[ -f "$input" ]] || { echo "Input missing" >&2; exit 2; }
umask 077
mkdir -p "$2"
out="$(cd "$2" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
/usr/bin/aa extract -i "$input" -d "$work"
# Apple on-device traces expand into .atrc; they may be files or bundles.
trace="$(find "$work" -name '*.atrc' -print -prune | head -n 1)"
[[ -n "$trace" ]] || { echo "No .atrc found; open the archive with Finder" >&2; exit 1; }
xcodebuild -version > "$out/xcode-version.txt"
source="$trace"
# Xcode versions supporting direct .atrc export can skip import.
if ! xcrun xctrace export --input "$source" --toc --output "$out/toc.xml" 2>"$out/direct-export.stderr"; then
  rm -f "$out/toc.xml"
  source="$work/imported.trace"
  xcrun xctrace import --input "$trace" --output "$source" >"$out/import.stdout" 2>"$out/import.stderr"
  xcrun xctrace export --input "$source" --toc --output "$out/toc.xml"
fi
# Export available power/energy/thermal/CPU tables only. Record unsupported
# tables rather than filling missing metrics with estimates. No upload.
python3 - "$source" "$out" <<'PY'
import pathlib, subprocess, sys, re, xml.etree.ElementTree as ET
source,out=sys.argv[1],pathlib.Path(sys.argv[2])
root=ET.parse(out/'toc.xml').getroot()
status=[]
for i,run in enumerate(root.findall('.//run'),1):
    number=run.get('number',str(i))
    if not number.isdigit(): continue
    schemas=sorted({t.get('schema','') for t in run.findall('./data/table')})
    for schema in schemas:
        if not re.search(r'power|energy|thermal|battery|cpu|time-profile|frequency|microstackshots|qos|charging|sleep|processlifecycle',schema,re.I): continue
        if not re.fullmatch(r'[A-Za-z0-9_.-]+',schema): continue
        target=out/f'run-{number}-{schema}.xml'
        xpath=f'/trace-toc/run[@number="{number}"]/data/table[@schema="{schema}"]'
        p=subprocess.run(['xcrun','xctrace','export','--input',source,'--xpath',xpath,'--output',str(target)],capture_output=True,text=True)
        status.append(f'{number}\t{schema}\t{p.returncode}\t{p.stderr.strip()}')
        if p.returncode: target.unlink(missing_ok=True)
(out/'export-status.tsv').write_text('\n'.join(status)+'\n')
print(f'Attempted {len(status)} matching table exports; verify schemas, units and process attribution in Instruments.')
PY
echo "Private outputs: $out"
