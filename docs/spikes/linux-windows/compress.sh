# Compresses the pictures that apps.sh took. Runs as globals.sh does.
cd /w
for f in foot editor editor2 firefox; do python3 - $f <<'P'
import sys; f=sys.argv[1]; d=open(f'/w/{f}.ppm','rb').read(); i=0
for _ in range(3): i=d.index(b'\n',i)+1
p=d[i:]; out=bytearray(len(p)//3*4); out[0::4]=p[2::3]; out[1::4]=p[1::3]; out[2::4]=p[0::3]; out[3::4]=b'\xff'*(len(p)//3); open(f'/tmp/{f}.raw','wb').write(out)
P
lz4 -b1 -i2 -T1 /tmp/$f.raw 2>&1 | tr "\b\r" "\n\n" | grep -a "MB/s" | tail -1; zstd -b1 -i2 -T1 /tmp/$f.raw 2>&1 | tr "\b\r" "\n\n" | grep -a "MB/s" | tail -1; done
python3 - <<'P'
a=open('/tmp/editor.raw','rb').read(); b=open('/tmp/editor2.raw','rb').read(); w=1920*4
rows=sum(a[i:i+w]!=b[i:i+w] for i in range(0,len(a),w)); print("rows that differ, a page on:",rows,"of 1200")
P
