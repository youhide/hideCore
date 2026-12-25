import socket,struct,sys,threading,time
port=int(sys.argv[1])
def conn():
    c=socket.create_connection(("127.0.0.1",port)); c.setsockopt(socket.IPPROTO_TCP,socket.TCP_NODELAY,1); return c
buf=bytearray(16<<20)
def ask(c,n):
    c.sendall(struct.pack("<I",n)); v=memoryview(buf)[:n]
    while v: v=v[c.recv_into(v):]
def times(name,n,k,c=None):
    c=c or conn(); t=[]
    for _ in range(20): ask(c,n)
    for _ in range(k):
        a=time.perf_counter(); ask(c,n); t.append((time.perf_counter()-a)*1e3); time.sleep(0.005)
    t.sort(); print(f"{name:34} median {t[k//2]:7.2f} ms   95% {t[int(k*.95)]:7.2f}   worst {t[-1]:7.2f}")
times("a letter's tile, 4 KB",4<<10,400)
times("a line, 40 KB",40<<10,300)
times("a window, 0.55 MB (LZ4)",550_000,200)
times("a Retina window, 2.2 MB",2_200_000,100)
times("a window as it is, 9.2 MB",9_200_000,40)
c=conn(); a=time.perf_counter(); n=60
for _ in range(n): ask(c,16<<20)
print(f"one stream: {n*16/(time.perf_counter()-a):.0f} MB/s")
stop=False
def load():
    c=conn()
    while not stop:
        a=time.perf_counter(); ask(c,2_200_000); time.sleep(max(0,1/30-(time.perf_counter()-a)))
th=threading.Thread(target=load); th.start(); times("a letter beside 30 Retina/s",4<<10,300); stop=True; th.join()
