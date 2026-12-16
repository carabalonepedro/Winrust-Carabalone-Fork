"""Runs a program on a hidden desktop, with its own empty settings folder, and photographs its windows.

foto.py out.png [--style brasa|zinco] [--wait s] [--size w,h] [--click x,y] [--rclick x,y] [--move x,y]
        [--wheel n] [--key code] [--text t] [--type t] [--sleep s] [--env K=V]
        [--file local/WinRust/x.txt=source] -- program.exe args
The actions run in the order given. --text goes to the window, --type to its first visible text field (| is Enter). More than one window: out.png, out-1.png, ..."""
import ctypes as C, ctypes.wintypes as W, sys, time, struct, zlib, threading, os, tempfile, shutil, subprocess
u=C.WinDLL('user32',use_last_error=True); g=C.WinDLL('gdi32'); k=C.WinDLL('kernel32',use_last_error=True)
for f,r,a in [(u.CreateDesktopW,W.HANDLE,[W.LPCWSTR,C.c_void_p,C.c_void_p,W.DWORD,W.DWORD,C.c_void_p]),(u.SetThreadDesktop,W.BOOL,[W.HANDLE]),(u.GetWindowDC,W.HDC,[W.HWND]),(u.GetDC,W.HDC,[W.HWND]),(g.CreateCompatibleDC,W.HDC,[W.HDC]),(g.CreateCompatibleBitmap,W.HBITMAP,[W.HDC,C.c_int,C.c_int]),(g.SelectObject,W.HANDLE,[W.HDC,W.HANDLE]),(u.PrintWindow,W.BOOL,[W.HWND,W.HDC,W.UINT]),(g.GetDIBits,C.c_int,[W.HDC,W.HBITMAP,W.UINT,W.UINT,C.c_void_p,C.c_void_p,W.UINT]),(u.PostMessageW,W.BOOL,[W.HWND,W.UINT,W.WPARAM,W.LPARAM]),(k.TerminateProcess,W.BOOL,[W.HANDLE,W.UINT]),(u.SendMessageTimeoutW,C.c_void_p,[W.HWND,W.UINT,W.WPARAM,W.LPARAM,W.UINT,W.UINT,C.c_void_p])]:
    f.restype=r; f.argtypes=a
class SI(C.Structure): _fields_=[('cb',W.DWORD),('r',W.LPWSTR),('desk',W.LPWSTR),('title',W.LPWSTR),('x',W.DWORD*7),('flags',W.DWORD),('show',W.WORD),('cb2',W.WORD),('r2',C.c_void_p),('h',W.HANDLE*3)]
class PI(C.Structure): _fields_=[('p',W.HANDLE),('t',W.HANDLE),('pid',W.DWORD),('tid',W.DWORD)]
a=sys.argv[1:]
if '--' not in a or a.index('--')<1 or a[-1]=='--': sys.exit(__doc__)
i=a.index('--'); o,cmd=a[:i],a[i+1:]; cmd[0]=os.path.abspath(cmd[0]); out=o[0]; wait=1.5; acts=[]; style='brasa'; env={}; files=[]
if not os.path.isfile(cmd[0]): sys.exit('not found: '+cmd[0])
if os.path.basename(cmd[0]).lower() in ('plugin-launcher.exe','winrust-fork.exe'): sys.exit('the installer is never run here')
ACTS=('click','rclick','move','wheel','key','text','type','size','sleep')
j=1
while j<len(o):
    if o[j]=='--wait': wait=float(o[j+1]); j+=2
    elif o[j]=='--style': style=o[j+1]; j+=2
    elif o[j]=='--env': K,V=o[j+1].split('=',1); env[K]=V; j+=2
    elif o[j]=='--file': files.append(o[j+1].split('=',1)); j+=2
    elif o[j][:2]=='--' and o[j][2:] in ACTS: acts.append((o[j][2:],o[j+1])); j+=2
    else: sys.exit('unknown option '+o[j]+'\n'+__doc__)
# the program's own settings, away from the user's
box=tempfile.mkdtemp(prefix='wrfoto-')
for k_,d_ in (('LOCALAPPDATA','local'),('APPDATA','roaming'),('TEMP','tmp'),('TMP','tmp')):
    os.makedirs(os.path.join(box,d_),exist_ok=True); os.environ[k_]=os.path.join(box,d_)
os.makedirs(os.path.join(box,'local','WinRust'))
open(os.path.join(box,'local','WinRust','style.txt'),'w').write(style)
for K,V in files: os.makedirs(os.path.dirname(os.path.join(box,K)),exist_ok=True); shutil.copy2(V,os.path.join(box,K))
os.environ.update(env)
shots=0
def png(p,w,h,d):
    raw=b''.join(b'\0'+b''.join(bytes((d[y*w*4+x*4+2],d[y*w*4+x*4+1],d[y*w*4+x*4])) for x in range(w)) for y in range(h))
    ch=lambda t,b: struct.pack('>I',len(b))+t+b+struct.pack('>I',zlib.crc32(t+b))
    open(p,'wb').write(b'\x89PNG\r\n\x1a\n'+ch(b'IHDR',struct.pack('>IIBBBBB',w,h,8,2,0,0,0))+ch(b'IDAT',zlib.compress(raw,6))+ch(b'IEND',b''))
def run():
    global shots
    u.SetProcessDpiAwarenessContext(C.c_void_p(-4))
    d=desk='wrfoto%d'%os.getpid(); d=u.CreateDesktopW(desk,None,None,0,0x10000000,None); assert d,C.get_last_error()
    assert u.SetThreadDesktop(d),C.get_last_error()
    si=SI(); si.cb=C.sizeof(si); si.desk='winsta0\\'+desk; pi=PI()
    line=subprocess.list2cmdline(cmd)
    assert k.CreateProcessW(None,C.create_unicode_buffer(line),None,None,False,0,None,None,C.byref(si),C.byref(pi)),C.get_last_error()
    time.sleep(wait)
    def wins():
        r=[]
        @C.WINFUNCTYPE(W.BOOL,W.HWND,W.LPARAM)
        def cb(h,_):
            p=W.DWORD(); u.GetWindowThreadProcessId(h,C.byref(p))
            if p.value==pi.pid and u.IsWindowVisible(h):
                b=W.RECT(); u.GetWindowRect(h,C.byref(b))
                if b.right-b.left>60 and b.bottom-b.top>20: r.append((h,b.right-b.left,b.bottom-b.top))
            return True
        u.EnumDesktopWindows(d,cb,0); return r
    try:
        for n,v in acts:
            ws=wins()
            if not ws: break
            h=ws[0][0]
            if n in('click','rclick','move'):
                x,y=map(int,v.split(',')); lp=(y<<16)|(x&0xffff)
                # to the child under the point, in its own coordinates
                pt=W.POINT(x,y); u.ClientToScreen(h,C.byref(pt)); t=h
                while True:
                    q=W.POINT(pt.x,pt.y); u.ScreenToClient(t,C.byref(q)); u.ChildWindowFromPointEx.restype=W.HWND; u.ChildWindowFromPointEx.argtypes=[W.HWND,W.POINT,W.UINT]; c=u.ChildWindowFromPointEx(t,q,1)
                    if not c or c==t: break
                    t=c
                lp=(q.y<<16)|(q.x&0xffff)
                u.PostMessageW(t,0x200,0,lp); time.sleep(.1)
                if n=='click': u.PostMessageW(t,0x201,1,lp); u.PostMessageW(t,0x202,0,lp)
                if n=='rclick': u.PostMessageW(t,0x204,2,lp); u.PostMessageW(t,0x205,0,lp)
            elif n=='wheel': u.PostMessageW(h,0x20A,(int(v)&0xffff)<<16,0)
            elif n=='key': u.PostMessageW(h,0x100,int(v,0),0)
            elif n=='text':
                for c in v: u.PostMessageW(h,0x102,ord(c),0)
            elif n=='type':
                e=[]
                @C.WINFUNCTYPE(W.BOOL,W.HWND,W.LPARAM)
                def ed(c,_):
                    b=C.create_unicode_buffer(64); u.GetClassNameW(c,b,64)
                    if u.IsWindowVisible(c) and (b.value.lower()=='edit' or b.value.upper().startswith('RICHEDIT')): e.append(c)
                    return True
                u.EnumChildWindows(W.HWND(h),ed,0)
                for c in v if e else '':
                    if c=='|': u.PostMessageW(e[0],0x100,13,0)
                    else: u.PostMessageW(e[0],0x102,ord(c),0)
            elif n=='size': x,y=map(int,v.split(',')); u.SetWindowPos(h,None,0,0,x,y,0x16)
            elif n=='sleep': time.sleep(float(v))
            time.sleep(.5)
        for n,(h,w,hh) in enumerate(wins()):
            s=u.GetDC(None); m=g.CreateCompatibleDC(s); b=g.CreateCompatibleBitmap(s,w,hh); g.SelectObject(m,b)
            ok=u.PrintWindow(h,m,2)
            buf=C.create_string_buffer(w*hh*4); bi=struct.pack('<IiiHHIIiiII',40,w,-hh,1,32,0,0,0,0,0,0)+b'\0'*16
            g.GetDIBits(m,b,0,hh,buf,C.create_string_buffer(bi),0)
            p=out if n==0 else '%s-%d%s'%(os.path.splitext(out)[0],n,os.path.splitext(out)[1]); png(p,w,hh,buf.raw); shots+=1; print(p,w,hh,'ok' if ok else 'printfail')
    finally:
        k.TerminateProcess(pi.p,0); k.WaitForSingleObject(W.HANDLE(pi.p),3000)
t=threading.Thread(target=run); t.start(); t.join()
shutil.rmtree(box,ignore_errors=True)
if not shots: sys.exit('no window appeared: raise --wait, or the program closed by itself')
