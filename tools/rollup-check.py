# tools/rollup-check.py [MAXSIZE] : release `try` on every lwc-rollup input up to MAXSIZE bytes vs the expected output; lists failures by size. Every failure is printed; ROLLUP_TIMEOUT (default 300 s) is the per-input limit, and timeouts are counted separately.
# The options are what @lwc/sfdc-lwc-compiler 15.0.11 passes to terser's minify (no `module`, no `toplevel`); the same object harness/oracle.mjs wrote the expected outputs with. Where terser threw, the port must throw the same error.
import json, glob, os, re, subprocess, sys
from concurrent.futures import ThreadPoolExecutor
O='{"compress":true,"mangle":true,"sourceMap":false,"format":{"wrap_func_args":false}}'
import pathlib; ROOT=str(pathlib.Path(__file__).resolve().parent.parent); root=ROOT+'/harness'
maxsize=int(sys.argv[1]) if len(sys.argv)>1 else 60000
jobs=[]
for exp in glob.glob(root+'/expected/lwc-rollup/**/*.json', recursive=True):
    rel=os.path.relpath(exp, root+'/expected/lwc-rollup')[:-5]
    inp=root+'/corpus/lwc-rollup/inputs/'+rel+'.js'
    if not os.path.exists(inp): continue
    sz=os.path.getsize(inp)
    if sz>maxsize: continue
    jobs.append((sz,rel,inp,exp))
TIMEOUT=int(os.environ.get('ROLLUP_TIMEOUT','300'))
def run(j):
    sz,rel,inp,exp=j
    e=json.load(open(exp))['sets']['lwc-rollup']
    try:
        r=subprocess.run([ROOT+'/target/release/examples/try',O],stdin=open(inp,'rb'),capture_output=True,timeout=TIMEOUT)
    except subprocess.TimeoutExpired:
        return (sz,rel,'timeout')
    a=r.stdout.decode('utf8','replace')
    if a.endswith('\n'): a=a[:-1]
    if e.get('kind')=='code':
        ec=e['code']
    else:
        # terser threw: the port must throw the same name, message, line and column.
        ec='ERROR '+e['name']+': '+e['message']+(' @%d:%d'%(e['line'],e['col']) if e.get('line') is not None else '')
        m=re.match(r'ERROR MinifyError \{ name: "([^"]*)", message: "(.*)", line: (?:Some\((\d+)\)|None), col: (?:Some\((\d+)\)|None) \}$',a)
        if m:
            try: msg=json.loads('"'+m.group(2)+'"')
            except ValueError: msg=m.group(2)
            a='ERROR '+m.group(1)+': '+msg+(' @%s:%s'%(m.group(3),m.group(4)) if m.group(3) else '')
    if a==ec: return None
    i=next((k for k in range(min(len(ec),len(a))) if ec[k]!=a[k]), min(len(ec),len(a)))
    return (sz,rel,i)
with ThreadPoolExecutor(8) as ex:
    res=[r for r in ex.map(run, jobs) if r]
res.sort()
to=[r for r in res if r[2]=='timeout']
print(len(jobs),'checked',len(res),'failing'+(f' ({len(to)} timed out after {TIMEOUT}s)' if to else ''))
for r in res: print(r)
