# Answers each request (4 bytes: how much) with that many bytes that do not compress.
import socket,struct,threading,os
big=os.urandom(16<<20)
def serve(c):
    c.setsockopt(socket.IPPROTO_TCP,socket.TCP_NODELAY,1)
    try:
        while True:
            h=c.recv(4,socket.MSG_WAITALL)
            if len(h)<4: return
            c.sendall(memoryview(big)[:struct.unpack("<I",h)[0]])
    except OSError: pass
s=socket.create_server(("0.0.0.0",7000))
while True: threading.Thread(target=serve,args=(s.accept()[0],),daemon=True).start()
