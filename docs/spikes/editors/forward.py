# What goes through an ssh connection's forwarded ports and sockets, both ways and many at once.
# forward.py NAME... on the computer that hideCore runs on. Before: gcc -static -o ~/listen listen.c
import subprocess,socket,os,sys,time,threading,hashlib,tempfile
os.chdir(tempfile.mkdtemp()); me=os.path.expanduser('~/listen')
def echo(make,size=5_000_000):
    d=os.urandom(size); s=make(); got=hashlib.sha256(); n=0
    t=threading.Thread(target=lambda:(s.sendall(d),s.shutdown(socket.SHUT_WR))); t.start()
    while (b:=s.recv(65536)): got.update(b); n+=len(b)
    t.join(); return got.digest()==hashlib.sha256(d).digest()
def tcp(p): return lambda: socket.create_connection(('127.0.0.1',p),30)
def unix(p):
    def f(): s=socket.socket(socket.AF_UNIX); s.connect(p); return s
    return f
def socks(p,port):
    def f():
        s=socket.create_connection(('127.0.0.1',p),30); s.sendall(b'\x05\x01\x00'); assert s.recv(2)==b'\x05\x00'
        s.sendall(b'\x05\x01\x00\x01\x7f\x00\x00\x01'+port.to_bytes(2,'big')); assert s.recv(10)[1]==0; return s
    return f
for name in sys.argv[1:]:
    os.chdir(tempfile.mkdtemp())
    h=name+'.hidecore'; subprocess.run(['scp','-qB',me,h+':listen'],check=True)
    local=[subprocess.Popen([me,x]) for x in ('7105',os.getcwd()+'/l.sock')]
    c=subprocess.Popen(['ssh','-T','-L','7101:127.0.0.1:7102','-L',os.getcwd()+'/f.sock:/tmp/ways.sock','-D','7103','-R','7104:127.0.0.1:7105','-R','/tmp/back.sock:'+os.getcwd()+'/l.sock',h,'./listen 7102 & ./listen /tmp/ways.sock & echo up; sleep 50'],stdout=subprocess.PIPE,text=True)
    c.stdout.readline(); time.sleep(1)
    for what,make in dict(port=tcp(7101),socket=unix(os.getcwd()+'/f.sock'),socks=socks(7103,7102)).items(): print('ok     ' if echo(make) else 'FAILED ',h,what,flush=True)
    r=[None]*60
    def one(i): 
        try: r[i]=echo(tcp(7101),100_000)
        except Exception as e: r[i]=e
    ts=[threading.Thread(target=one,args=(i,)) for i in range(60)]; [t.start() for t in ts]; [t.join() for t in ts]; print('ok     ' if all(x is True for x in r) else 'FAILED ',h,'60 connections to the port at once',[x for x in r if x is not True][:2])
    for what,to in (('port back','/dev/tcp/127.0.0.1/7104'),):
        o=subprocess.run(['ssh',h,f"bash -c 'exec 3<>{to}; echo hello >&3; head -1 <&3'"],capture_output=True,text=True); print('ok     ' if o.stdout=='hello\n' else 'FAILED ',h,what,o.stderr[-200:])
    o=subprocess.run(['ssh',h,'curl -s -m 5 --unix-socket /tmp/back.sock http://x/hello | head -1'],capture_output=True,text=True); print('ok     ' if o.returncode==0 and 'GET /hello' in subprocess.run(['ssh',h,'curl -s -m 3 --http0.9 --unix-socket /tmp/back.sock http://x/hello'],capture_output=True,text=True).stdout else 'FAILED ',h,'socket back')
    c.terminate(); c.wait(); [p.kill() for p in local]; subprocess.run(['ssh',h,'pkill listen; rm -f listen /tmp/ways.sock /tmp/back.sock'])
