# band.py <png>…: смуга відблиску на передній грані вази — 6 % найяскравіших пікселів грані,
# найбільша зв’язна пляма: кут осі до горизонталі (+ — вгору праворуч), співвідношення осей, товщина, контраст
import sys, numpy as np
from PIL import Image, ImageDraw
POLY=[(90,188),(155,98),(198,94),(220,125),(216,148),(135,212),(118,212)]
def comp(m):
    best=[];seen=np.zeros_like(m)
    for y,x in zip(*np.nonzero(m)):
        if seen[y,x]: continue
        st=[(y,x)];seen[y,x]=1;c=[]
        while st:
            a,b=st.pop();c.append((a,b))
            for i in(-1,0,1):
                for j in(-1,0,1):
                    if m[a+i,b+j] and not seen[a+i,b+j]: seen[a+i,b+j]=1;st.append((a+i,b+j))
        if len(c)>len(best): best=c
    return np.array(best,float)
def run(p):
    im=Image.open(p).convert('RGB').resize((325,325),Image.BOX);A=np.asarray(im,float)
    M=Image.new('1',(325,325));ImageDraw.Draw(M).polygon(POLY,fill=1);M=np.asarray(M)
    L=A@[.2126,.7152,.0722];t=np.quantile(L[M],.94);c=comp(M&(L>=t));w,V=np.linalg.eigh(np.cov(c.T))
    ang=np.degrees(np.arctan2(-V[0,1],V[1,1]));ang=(ang+90)%180-90
    med=np.median(A[M],0);pk=A[M&(L>=t)].mean(0)
    print(f"{p:42} кут {ang:+5.0f}°  осі {np.sqrt(w[1]/w[0]):4.1f}  σ {np.sqrt(w[1]):4.1f}×{np.sqrt(w[0]):3.1f}px центр ({c[:,1].mean():.0f},{c[:,0].mean():.0f})  контраст {pk.mean()/med.mean():.2f} пік {tuple(int(q) for q in pk)} мед {tuple(int(q) for q in med)}")
for p in sys.argv[1:]: run(p)
