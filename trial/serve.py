# like GitHub: /latest redirects to the tag in the file "latest"
import http.server,sys,os
os.chdir(sys.argv[1])
class H(http.server.SimpleHTTPRequestHandler):
    def do_GET(s):
        if s.path=='/releases/latest':
            t=open('latest').read().strip()
            s.send_response(302); s.send_header('Location','http://127.0.0.1:8899/releases'+(t and '/tag/'+t)); s.end_headers()
        else: super().do_GET()
    def log_message(*a): pass
http.server.ThreadingHTTPServer(('127.0.0.1',8899),H).serve_forever()
