# Reconstruit coconoyau.ico à partir de logo.svg (rsvg-convert + Pillow)
import struct, subprocess
from PIL import Image
S=[16,24,32,48,64,128,256]
imgs=[]
for s in S+[512]:
    subprocess.run(['rsvg-convert','-w',str(s),'-h',str(s),'logo.svg','-o',f'logo-{s}.png'],check=True)
for s in S:
    if s==256: imgs.append(open('logo-256.png','rb').read()); continue
    im=Image.open(f'logo-{s}.png').convert('RGBA')
    pix=b''.join(bytes((b,g,r,a)) for y in range(s-1,-1,-1) for r,g,b,a in [im.getpixel((x,y)) for x in range(s)])
    imgs.append(struct.pack('<IiiHHIIiiII',40,s,s*2,1,32,0,len(pix),0,0,0,0)+pix+bytes(((s+31)//32)*4*s))
off=6+16*len(S); head=struct.pack('<HHH',0,1,len(S)); body=b''
for s,d in zip(S,imgs):
    head+=struct.pack('<BBBBHHII',s%256,s%256,0,0,1,32,len(d),off); off+=len(d); body+=d
open('coconoyau.ico','wb').write(head+body)
