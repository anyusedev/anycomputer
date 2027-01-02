import http.server, sys
PAGE = b"""<!doctype html><title>page</title><body style="margin:0;height:4000px;font:16px sans-serif">
<button style="position:absolute;left:20px;top:10px;width:200px;height:120px" id=b>Press</button>
<input id=i style="position:absolute;left:20px;top:150px"><div id=c style="position:absolute;left:250px;top:10px;width:100px;height:100px;background:red"></div>
<script>let n=0;const say=s=>fetch('/say?'+encodeURIComponent(s));
for(const t of ['mousedown','mouseup','click','contextmenu','keydown','focus','blur','visibilitychange'])(['focus','blur'].includes(t)?window:document).addEventListener(t,e=>say(t+' trusted='+e.isTrusted+(e.clientX!==undefined?' at='+e.clientX+','+e.clientY+' on='+e.target.tagName:'')+(e.key?' key='+e.key:'')+(t=='visibilitychange'?' '+document.visibilityState:'')));
b.onclick=()=>{n++;c.style.background=n%2?'lime':'red';say('PRESSED '+n)};i.oninput=()=>say('TEXT '+i.value);onscroll=()=>say('SCROLLED '+scrollY);say('READY '+document.visibilityState+' '+innerWidth+'x'+innerHeight)</script>"""
import urllib.parse
log = open(sys.argv[1], "a", buffering=1)
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path.startswith("/say?"): log.write(("chrome " if "Chrome" in self.headers["User-Agent"] else "safari ") + urllib.parse.unquote(self.path[5:]) + "\n")
        self.send_response(200); self.send_header("Content-Type", "text/html"); self.end_headers(); self.wfile.write(PAGE)
    def log_message(self, *a): pass
s = http.server.ThreadingHTTPServer(("127.0.0.1", 8123), H); s.serve_forever()
