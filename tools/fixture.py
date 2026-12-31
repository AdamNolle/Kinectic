"""Create a synthetic 240 mm-tall fluted vessel for desktop and MCP checks."""
from math import sin, cos, tau, exp
from pathlib import Path
import struct,sys
out=Path(sys.argv[1])
out.parent.mkdir(parents=True,exist_ok=True)
n=168
h=162
with out.open('xb') as f:
    f.write(f"""ply
format binary_little_endian 1.0
element vertex {n*(h+1)}
property float x
property float y
property float z
property uchar red
property uchar green
property uchar blue
property uchar alpha
element face {2*n*h}
property list uchar uint vertex_indices
end_header
""".encode())
    for j in range(h+1):
        t=j/h
        for i in range(n):
            a=tau*i/n
            flute=sin(18*a+8*t)
            r=(0.054+0.036*sin(t*5.3-0.4)+0.035*exp(-((t-1)/0.085)**2))*(1+0.049*flute)
            light=.72+.22*cos(a-2.1)+.07*flute
            f.write(struct.pack('<fff4B',r*cos(a),.24*t,-1+r*sin(a),int(205*light),int(169*light),int(119*light),255))
    for j in range(h):
        for i in range(n):
            a=j*n+i
            b=j*n+(i+1)%n
            for tri in ((a,a+n,b),(b,a+n,b+n)):
                f.write(struct.pack('<BIII',3,*tri))
