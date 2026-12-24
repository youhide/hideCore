# damage.py LOG SECONDS SCALE: what a client's commits damage, from WAYLAND_DEBUG=client
import re,sys
log,secs=sys.argv[1],float(sys.argv[2])
size={}; attached={}; dmg={}; frames=[]; total=0
for l in open(log,errors='replace'):
    m=re.search(r'wl_shm_pool[#@]\d+\.create_buffer\(new id wl_buffer[#@](\d+), -?\d+, (\d+), (\d+)',l)
    if m: size[m[1]]=(int(m[2]),int(m[3])); continue
    m=re.search(r'wl_surface[#@](\d+)\.(\w+)\((.*?)\)\s*$',l)
    if not m: continue
    s,what,a=m[1],m[2],m[3]
    if what=='attach':
        b=re.search(r'wl_buffer[#@](\d+)',a); attached[s]=b and b[1]
    elif what in('damage','damage_buffer'):
        dmg.setdefault(s,[]).append([int(v) for v in a.split(',')])
    elif what=='commit' and dmg.get(s):
        w,h=size.get(attached.get(s),(1<<30,1<<30))
        area=0
        for x,y,dw,dh in dmg.pop(s):
            x2,y2=min(x+dw,w),min(y+dh,h); x,y=max(x,0),max(y,0)
            area+=max(0,x2-x)*max(0,y2-y)
        frames.append(min(area,w*h) if w<1<<30 else area)
fr=sorted(frames); n=len(fr)
print(f"{n} frames, {n/secs:.0f}/s, largest buffer {max(size.values(),default=None)}, damage median {fr[n//2]*4/1024 if n else 0:.0f} kB, max {fr[-1]*4/1024 if n else 0:.0f} kB, together {sum(fr)*4/secs/1e6:.1f} MB/s")
