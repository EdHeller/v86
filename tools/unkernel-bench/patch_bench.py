"""Write a TempleOS ISO whose Once.HC prints serial markers and runs a small CPU benchmark.

Markers on COM1: "BOOT OK" (desktop up, Once.HC running), "INT DONE", "FP DONE", "MEM DONE",
"R <checksums>", "SELFTEST DONE". The host times the gaps between markers.

usage: TOS_ISO=TempleOS.ISO python3 patch_bench.py <v86 repo>/tests/x64/manual/templeos out.ISO [scale]
"""
import os, struct, sys
sys.path.insert(0, sys.argv[1])
import tosfile  # reads TOS_ISO

scale = int(sys.argv[3]) if len(sys.argv) > 3 else 1
n_int = 20000000 * scale
n_fp = 500000 * scale
n_mem = 4 * scale
body = ('''U0 S(U8 *s){while(*s)OutU8(0x3F8,*s++);}
U0 T(){
U8 b[96],*m=MAlloc(1<<20);I64 i,j,k=0,p=0;F64 f=0;
S("BOOT OK\\n");
for(i=0;i<%d;i++)k+=i*i^k>>3;
S("INT DONE\\n");
for(i=1;i<%d;i++)f+=Sqrt(i)*Sin(i);
S("FP DONE\\n");
for(j=0;j<%d;j++){MemSet(m,1,1<<20);for(i=2;i<1<<20;i++)if(m[i])for(p=i*i;p<1<<20;p+=i)m[p]=0;}
for(i=2,p=0;i<1<<20;i++)p+=m[i];
S("MEM DONE\\n");
StrPrint(b,"R k=%%d f=%%.6f primes=%%d\\n",k,f,p);S(b);
S("SELFTEST DONE\\n");
}
T;
''' % (n_int, n_fp, n_mem)).encode()
d = bytearray(tosfile.d)
for i, clus, size in tosfile.find('Once.HC.Z'):
    assert len(body) + 17 <= size, (len(body), size)
    hdr = struct.pack('<QQB', 17 + len(body), len(body), 1)
    d[clus*512: clus*512 + 17 + len(body)] = hdr + body
    struct.pack_into('<Q', d, i + 46, 17 + len(body))
open(sys.argv[2], 'wb').write(d)
print('patched', len(body), 'bytes; scale', scale)
