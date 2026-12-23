#!/usr/bin/env python3
"""Форма вази каталогу й напрямок лампи за фото магазину (Silk+ Gold, 325 × 325).

uv run --no-project --with scipy --with numpy python tools/material-stand/vase_fit.py

Сліди контуру, ребер стрічок і трьох смуг відблиску зняті з фото руками (пікселі фото). Смуга —
лінія, де дотична до шару перпендикулярна до напрямку посередині між оком і лампою. Результат —
сталі `crates/viewer/src/specimen.rs` і азимут `ROOM_KEY_DIR` (env.wgsl). Висоту лампи так не
знайти: похибка від неї майже не залежить. Близько 10 с."""
import numpy as np
from scipy.optimize import least_squares

H = 58.0
s = np.pi / 2
a = lambda *p: np.array(p, float)
# Стрічка ліворуч: A — лівий край, Bb — правий; праворуч: C — лівий, Dd — правий. *S — силует.
# M — смуга на передній грані, R1 — на стрічці, F1 — на задній грані.
A=a((161,71),(158,80),(150,90),(140,100),(128,110),(116,120),(100,132),(90,141),(80,150))
AS=a((70,161),(65,172),(63,183),(64,192),(67,200),(72,207))
Bb=a((178,73),(176,85),(170,95),(162,103),(150,113),(138,123),(125,133),(110,146),(95,159),(85,169),(78,180),(74,192),(74,202),(76,210))
BS=a((80,217),(90,229),(100,238),(110,246),(120,252))
CS=a((202,71),(210,78),(220,87),(230,97),(236,104))
C=a((241,115),(243,124),(240,135),(233,146),(222,157),(210,170),(200,180),(185,192),(170,204),(160,211),(150,222),(143,232),(139,242),(138,250),(140,256))
DS=a((243,108),(250,118),(254,130),(255,138),(253,148),(247,161))
Dd=a((240,170),(230,180),(220,189),(210,198),(200,206),(151,256))
ES=a((250,167),(254,180),(255,190),(250,205),(240,219),(230,229),(220,239),(210,247),(201,254))
FS=a((120,71),(110,78),(100,87),(90,97),(80,108),(72,122),(69,133),(71,142),(77,152))
M=a((82,206),(100,203),(115,197),(130,190),(145,184),(160,177),(175,173),(195,169),(210,166))
R1=a((122,120),(131,118),(141,116));F1=a((112,79),(122,75),(132,71))
t = np.linspace(0, 1, 150)[:, None]
w = np.linspace(0, 1, 61)[None, :]


def dist(Q,L):
    if len(L)<2:return np.full(len(Q),60.)
    o=L[:-1];d=L[1:]-o;u=np.clip(((Q[:,None]-o)*d).sum(-1)/((d*d).sum(-1)+1e-9),0,1)
    return np.sqrt((((o+u[...,None]*d)-Q[:,None])**2).sum(-1).min(1))


def model(q):
    R, rim, barrel, phase, twist, band, bulge, edge, rib, az, elv, k, cx, cy, D = q
    r = R * (rim + (1 - rim) * np.sin(np.pi * t) ** barrel)
    turn = phase - twist * (1 - t)
    b = np.full_like(r, band)
    tz, D = H * .47, D * 100
    k = k * D / 172
    e = np.arcsin((H - tz) / D)
    eye = np.array([0, -D * np.cos(e), tz + D * np.sin(e)])
    f = np.array([0, 0, tz]) - eye
    f /= np.linalg.norm(f)
    rt = np.array([1, 0, 0.])
    up = np.cross(rt, f)
    bu, c1, c2, rb = bulge, 0, edge, rib
    L = np.array([np.sin(az) * np.cos(elv), -np.cos(az) * np.cos(elv), np.sin(elv)])
    def pr(P):
        q=P-eye;d=q@f;return np.stack([cx+k*(q@rt)/d,cy-k*(q@up)/d],-1)
    def surf(c,rr,g0):
        g=c+g0;P=np.stack([rr*np.cos(g),rr*np.sin(g),np.broadcast_to(t*H,rr.shape)],-1)
        T=np.gradient(P,axis=1);T/=np.linalg.norm(T,axis=-1,keepdims=True)
        V=eye-P;V/=np.linalg.norm(V,axis=-1,keepdims=True)
        # назовні: дотична × вертикаль
        N=np.stack([T[...,1],-T[...,0]],-1);Fv=((L+V)*T).sum(-1);X=pr(P);out=[]
        for j in range(Fv.shape[1]):
            for i in np.nonzero(Fv[:-1,j]*Fv[1:,j]<0)[0]:
                if (N[i,j]*V[i,j,:2]).sum()>0 and (N[i,j]*L[:2]).sum()>0:
                    u=Fv[i,j]/(Fv[i,j]-Fv[i+1,j]);out.append(X[i,j]*(1-u)+X[i+1,j]*u)
        return X,np.array(out)
    def face(n):
        c=(w-.5)*(s-2*b);v=2*w-1;fl=np.cos(s/2-b)/np.cos(c)
        return surf(c,r*(fl+(1-fl)*(bu+c1*v+c2*v*v)),turn+s/2+n*s)
    def rib(n):
        c=(2*w-1)*b;fl=np.cos(b)/np.cos(c);return surf(c,r*(fl+(1-fl)*rb),turn+n*s)
    return face(0),face(1),face(-1),rib(0),rib(1)
lx=lambda X:X[np.arange(len(X)),X[...,0].argmin(1)]
rx=lambda X:X[np.arange(len(X)),X[...,0].argmax(1)]
def parts(p):
    (X0,b0),(X1,_),(Xm,bm),(Y0,br),(Y1,_)=model(p)
    ed=[dist(A,Y0[:,0]),dist(AS,lx(Y0)),dist(Bb,Y0[:,-1]),dist(BS,lx(X0)),dist(CS,rx(X0)),dist(C,Y1[:,0]),dist(DS,rx(Y1)),dist(Dd,Y1[:,-1]),dist(ES,rx(X1)),dist(FS,lx(Xm))]
    return ed,[dist(M,b0),dist(R1,br),dist(F1,bm)]


NAMES = 'RADIUS RIM BARREL PHASE TWIST BAND BULGE BULGE_EDGE BAND_BULGE азимут висота масштаб cx cy відстань/100'.split()
q0 = np.array([32.6, .39, .9, -1.31, 2.19, .162, -.587, -.2, -.38, -.74, .45, 550, 160, 167.5, 6.2])


def residual(q):
    e, b = parts(q)
    return np.concatenate(e + [1.5 * x for x in b])


if __name__ == '__main__':
    o = least_squares(residual, q0, x_scale=np.abs(q0) * .1, diff_step=1e-3, loss='soft_l1', f_scale=3, max_nfev=25)
    e, b = parts(o.x)
    rms = lambda v: float(np.sqrt(np.mean(np.concatenate(v) ** 2)))
    for n, v in zip(NAMES, o.x):
        print(f'{n:14} {np.degrees(v) if n in ("азимут", "висота") else v:9.3f}')
    print(f'похибка, пікселів із 325: краї {rms(e):.2f}, смуги', [round(rms([x]), 2) for x in b])
