import json,subprocess,sys,time,base64,os
B=sys.argv[1]; OUT=sys.argv[2]; os.makedirs(OUT,exist_ok=True)
p=subprocess.Popen([B,'stdio','--standalone'],stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True)
n=0; shots=0
def rpc(m,a):
    global n; n+=1
    p.stdin.write(json.dumps({"jsonrpc":"2.0","id":n,"method":m,"params":a})+"\n"); p.stdin.flush()
    while True:
        r=json.loads(p.stdout.readline())
        if r.get("id")==n: return r
rpc("initialize",{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"x","version":"0"}})
p.stdin.write('{"jsonrpc":"2.0","method":"notifications/initialized"}\n')
def t(tool,quiet=0,limit=3500,**a):
    global shots
    s=time.time(); r=rpc("tools/call",{"name":"computer_"+tool,"arguments":a}); ms=int((time.time()-s)*1000)
    res=r.get("result",r); text=""
    for c in res.get("content",[]):
        if c["type"]=="image":
            shots+=1; f=f"{OUT}/{shots:02}.{'png' if 'png' in c['mimeType'] else 'jpg'}"; open(f,"wb").write(base64.b64decode(c["data"])); text+=f"<{f}> "
        else: text+=c["text"]
    if not quiet: print(f"## {tool} {a} [{ms} ms, {len(text)} chars]{' ERROR' if res.get('isError') else ''}\n{text[:limit]}\n",flush=True)
    return text
def sh(c): print("$",c,flush=True); subprocess.run(c,shell=True)
def on(**a):
    b=t("cursor_position",1); r=t("click_on",**a); c=t("cursor_position",1)
    if b!=c: print("!! pointer moved",b,c)
    return r
def section(s): print(f"\n======== {s}",flush=True)
def wid(s): return int(s.split("window id ")[1].split(")")[0])
