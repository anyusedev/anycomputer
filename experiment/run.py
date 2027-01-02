import os; exec(open(os.path.join(os.path.dirname(os.path.abspath(__file__)),"try.py")).read())
section("Calculator")
t("open_app",name="Calculator"); calc=t("find"); cid=wid(calc)
t("find",text="7"); t("find",text="button",limit=600); t("find",text="Scientific"); t("find",text="no such")
for k in ["7","Multiply","6","Equals"]: on(name=k)
t("screenshot"); t("find",text="42"); on(name="Clos"); on(name="nothing")
section("TextEdit")
open("/tmp/a.txt","w").write("hello"); sh("open -a TextEdit /tmp/a.txt"); time.sleep(3)
t("find"); on(name="Show Fonts"); t("screenshot"); t("find",text="font",limit=1500)
on(name="Save As…"); on(name="Page Setup…"); t("screenshot"); t("find"); on(name="Cancel"); t("find")
section("Calculator behind")
t("find",window=cid); on(name="All Clear",window=cid); on(name="Clear",window=cid); on(name="9",window=cid); t("find",window=cid,text="text"); t("screenshot")
section("Chrome")
html="""<title>Shop</title><h1>Hello page</h1><p>Some words to read.</p><button onclick="this.textContent='Bought'">Buy now</button>
<a href="#x">Read more</a><label>Your name <input id=n></label><input type=password value=secret aria-label=Pass><input type=checkbox aria-label="Agree">
<select aria-label="Size"><option>Small<option>Large</select><div onclick="this.textContent='div clicked'">Plain div</div><div role=button tabindex=0 onclick="this.textContent='role clicked'">Role div</div>
<div style="height:3000px"></div><button onclick="this.textContent='Done far'">Far button</button>"""
open("/tmp/p.html","w").write(html)
sh("open -na 'Google Chrome' --args --no-first-run --no-default-browser-check --user-data-dir=/tmp/cprof file:///tmp/p.html"); time.sleep(6)
t("screenshot"); c=t("find",limit=6000); t("find",limit=300); 
def page():
    on(name="Buy now"); t("find",text="bought"); on(name="Your name"); t("type",text="Lee"); t("find",text="text field"); t("find",text="Pass")
    on(name="Agree"); t("find",text="Agree"); on(name="Plain div"); t("find",text="div"); on(name="Role div"); t("find",text="role"); on(name="Size"); t("find"); t("screenshot"); on(name="Large"); t("find",text="Size"); t("screenshot")
    on(name="Far button"); t("find",text="far"); t("screenshot"); on(name="New Tab"); t("screenshot")
page()
section("Safari")
sh("open -a Safari /tmp/p.html"); time.sleep(6)
t("screenshot"); t("find",limit=5000); page()
section("Settings"); t("open_app",name="System Settings"); time.sleep(2); t("find"); on(name="General"); time.sleep(1); t("find"); on(name="About"); time.sleep(1); t("find"); t("screenshot")
section("Finder"); sh("open /Applications"); time.sleep(2); t("find"); on(name="Safari"); t("screenshot")
section("Firefox"); sh("open -a Firefox /tmp/p.html"); time.sleep(8); t("find",limit=1500); t("screenshot")
section("Electron")
sh("mkdir -p /tmp/el && cd /tmp/el && npm init -y >/dev/null && npm i electron >/dev/null 2>&1; echo \"const {app,BrowserWindow}=require('electron');app.whenReady().then(()=>new BrowserWindow({width:700,height:500}).loadFile('/tmp/p.html'))\" > main.js; (npx electron main.js >/tmp/el.log 2>&1 &) ; sleep 8; tail -3 /tmp/el.log")
t("find",limit=3000); on(name="Buy now"); t("find",text="bought"); on(name="Your name"); t("type",text="Lee"); t("find",text="text field"); t("screenshot")
