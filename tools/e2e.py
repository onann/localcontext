"""Prueba de interfaz de LocalCompanion contra un servidor OpenAI falso local.

Arranca la app con LOCALCOMPANION_DATA apuntando a target\\e2e\\data, abre una
ventana de prueba y verifica captura, respuesta con vision, OCR, historial,
ajustes y cierre limpio. Las capturas PNG quedan en target\\e2e y se
conservan: solo se borra target\\e2e\\data, al empezar y al terminar.

Uso: python tools\\e2e.py target\\release\\localcompanion.exe [--portapapeles]
(Sin ruta, usa `target\\release\\localcompanion.exe` junto a este script.)

Con `--portapapeles` (por defecto desactivado: toca el portapapeles del
usuario) «Copiar» se comprueba leyendo `CF_DIB` y «PNG» y comparando
dimensiones y esquinas. Sin él, «Copiar» y «Copiar todo» solo se comprueban
presentes y activados: ningún clic ni envío del guion escribe en el
portapapeles del usuario.

Aviso: abre ventanas y toma el foco; dura menos de un minuto en la
práctica (límite global de 240 s).
"""

import atexit,ctypes as C,ctypes.wintypes as W,json,os,sys,time,threading,subprocess,struct,zlib,shutil,base64,glob,re
from http.server import BaseHTTPRequestHandler,ThreadingHTTPServer
try:sys.stdout.reconfigure(encoding='utf-8',errors='replace')
except Exception:pass # La consola heredada (cp1252) no codifica U+200B ni otros caracteres de view().
u=C.WinDLL('user32',use_last_error=True);g=C.WinDLL('gdi32');k=C.WinDLL('kernel32')
u.SetProcessDpiAwarenessContext.argtypes=[C.c_void_p];u.SetProcessDpiAwarenessContext(C.c_void_p(-4))
for f in('FindWindowW','FindWindowExW','GetDC','GetWindow'):getattr(u,f).restype=C.c_void_p
u.FindWindowExW.argtypes=[C.c_void_p,C.c_void_p,C.c_wchar_p,C.c_wchar_p]
u.PostMessageW.argtypes=[C.c_void_p,C.c_uint,C.c_size_t,C.c_ssize_t]
u.SendMessageW.argtypes=[C.c_void_p,C.c_uint,C.c_size_t,C.c_void_p];u.SendMessageW.restype=C.c_ssize_t
u.GetWindowRect.argtypes=[C.c_void_p,C.c_void_p];u.IsWindowVisible.argtypes=[C.c_void_p];u.PrintWindow.argtypes=[C.c_void_p,C.c_void_p,C.c_uint];u.UpdateWindow.argtypes=[C.c_void_p]
for f in('CreateCompatibleDC','CreateCompatibleBitmap','SelectObject'):getattr(g,f).restype=C.c_void_p
g.CreateCompatibleBitmap.argtypes=[C.c_void_p,C.c_int,C.c_int];g.CreateCompatibleDC.argtypes=[C.c_void_p];g.SelectObject.argtypes=[C.c_void_p]*2
g.GetDIBits.argtypes=[C.c_void_p,C.c_void_p,C.c_uint,C.c_uint,C.c_void_p,C.c_void_p,C.c_uint]
u.GetDC.argtypes=[C.c_void_p]
u.FindWindowW.argtypes=[C.c_void_p,C.c_wchar_p]
u.IsWindow.argtypes=[C.c_void_p];u.IsWindow.restype=C.c_bool
u.GetWindowThreadProcessId.argtypes=[C.c_void_p,C.POINTER(C.c_uint)];u.GetWindowThreadProcessId.restype=C.c_uint
u.GetWindow.argtypes=[C.c_void_p,C.c_uint];u.GetWindow.restype=C.c_void_p
u.GetClassNameW.argtypes=[C.c_void_p,C.c_void_p,C.c_uint];u.GetClassNameW.restype=C.c_int
u.GetWindowLongW.argtypes=[C.c_void_p,C.c_int];u.GetWindowLongW.restype=C.c_ssize_t
u.DestroyWindow.argtypes=[C.c_void_p];u.DestroyWindow.restype=C.c_bool
u.CreateWindowExW.argtypes=[C.c_uint,C.c_wchar_p,C.c_wchar_p,C.c_uint,C.c_int,C.c_int,C.c_int,C.c_int,C.c_void_p,C.c_void_p,C.c_void_p,C.c_void_p];u.CreateWindowExW.restype=C.c_void_p
# Bloqueo de sesión: señal principal WTSQuerySessionInformationW
# (WTSSessionInfoEx, SessionFlags: 0 bloqueada, 1 desbloqueada,
# 0xFFFFFFFF desconocido). El nombre del escritorio de entrada NO basta
# por sí solo: en Windows 11 la pantalla de bloqueo inicial se muestra
# en el escritorio «Default». Se mantiene como segunda comprobación:
# OpenInputDesktop falla o devuelve otro nombre.
# OpenInputDesktop DEVUELVE el handle (no lo rellena): el tercer parámetro
# es la máscara de acceso, DESKTOP_READOBJECTS (0x0001).
wt=C.WinDLL('wtsapi32',use_last_error=True)
wt.WTSQuerySessionInformationW.argtypes=[C.c_void_p,C.c_uint,C.c_uint,C.POINTER(C.c_void_p),C.POINTER(C.c_ulong)];wt.WTSQuerySessionInformationW.restype=C.c_bool
wt.WTSFreeMemory.argtypes=[C.c_void_p];wt.WTSFreeMemory.restype=C.c_bool
u.OpenInputDesktop.argtypes=[C.c_uint,C.c_int,C.c_uint];u.OpenInputDesktop.restype=C.c_void_p
u.GetUserObjectInformationW.argtypes=[C.c_void_p,C.c_int,C.c_void_p,C.c_ulong,C.POINTER(C.c_ulong)];u.GetUserObjectInformationW.restype=C.c_bool
u.CloseDesktop.argtypes=[C.c_void_p];u.CloseDesktop.restype=C.c_bool
k.GetCurrentThreadId.restype=C.c_uint
u.GetThreadDesktop.argtypes=[C.c_void_p];u.GetThreadDesktop.restype=C.c_void_p
# Constantes de mensajes, contrastadas con la crate windows 0.58
# (Win32::UI::WindowsAndMessaging y Win32::UI::Input::KeyboardAndMouse).
# La app usa además sus propios IDs y WM_APP_* (src/util.rs, src/settings.rs,
# src/chat.rs); WM_APP+1/+2 coinciden con WM_APP_TRAY/WM_APP_CAPTURE.
WM_APP=32768;WM_APP_TRAY=WM_APP+1;WM_APP_CAPTURE=WM_APP+2
WM_CHAR=258;WM_CLOSE=16;WM_COMMAND=273;WM_DESTROY=2;WM_GETTEXT=13;WM_GETTEXTLENGTH=14
WM_KEYDOWN=256;WM_LBUTTONDOWN=513;WM_LBUTTONUP=514;WM_MENUCHAR=288;WM_MOUSEMOVE=512;WM_PAINT=15;WM_SETTEXT=12;WM_TIMER=275
MN_GETHMENU=481;MNC_EXECUTE=2
MIIM_STATE=1;MIIM_ID=2;MIIM_SUBMENU=4;MIIM_FTYPE=0x100;MFS_DISABLED=3;MFS_HILITE=0x80;MFT_SEPARATOR=0x8
CB_ADDSTRING=323;CB_FINDSTRINGEXACT=344;CB_GETCOUNT=326;CB_GETCURSEL=327;CB_GETLBTEXT=328;CB_GETLBTEXTLEN=329;CB_RESETCONTENT=331;CB_SETCURSEL=334;CB_SHOWDROPDOWN=335
LB_GETCOUNT=0x18B
CBN_EDITCHANGE=5;CBN_SELCHANGE=1;BN_CLICKED=0
BM_GETCHECK=240;BM_SETCHECK=241;BM_CLICK=245
PW_RENDERFULLCONTENT=2
VK_DOWN=40;VK_ESCAPE=27;VK_LEFT=37;VK_RETURN=13;VK_RIGHT=39;VK_SHIFT=16;VK_UP=38
SM_CXSCREEN=0;SM_CYSCREEN=1;SM_CXVIRTUALSCREEN=78;SM_CYVIRTUALSCREEN=79;SM_XVIRTUALSCREEN=76;SM_YVIRTUALSCREEN=77
ID_CHECK=21;ID_SEND=10;ID_TRANSLATE=14;ID_SAVE=20;ID_SAVE_AS=21;ID_COPY_CAPTURE=22;ID_SELECT_TEXT=24;ID_TEXT_BACK=25;ID_TEXT_COPY_ALL=26;ID_TEXT_STOP=28;ID_DIAG_ON=24;ID_DIAG_OPEN=25;ID_CLOSE_ALL=6;ID_FIND=7
GW_OWNER=4;GW_CHILD=5;IDOK=1;IDCANCEL=2;GWL_STYLE=-16;GWLP_ID=-12
WS_POPUP=0x80000000;WS_VISIBLE=0x10000000;WS_CHILD=0x40000000;WS_EX_TOOLWINDOW=0x00000080;WS_VSCROLL=0x200000
BS_AUTOCHECKBOX=3;BS_TYPEMASK=0xF
def desktop_name(desktop):
    # Nombre de un escritorio abierto (UOI_NAME = 2, no 4). No cierra el
    # handle: lo hace quien lo abrió. Devuelve None si no se puede leer.
    try:
        needed=C.c_ulong(0)
        # Con búfer nulo devuelve FALSE y ERROR_INSUFFICIENT_BUFFER (122),
        # pero rellena el tamaño necesario: no se exige TRUE aquí.
        u.GetUserObjectInformationW(desktop,2,None,0,C.byref(needed))
        if not needed.value:
            return None
        buf=C.create_string_buffer(needed.value)
        if not u.GetUserObjectInformationW(desktop,2,buf,needed.value,None):
            return None
        return buf.raw[:needed.value].decode('utf-16-le').rstrip('\x00')
    except Exception:
        return None
# Solo los primeros 16 bytes de WTSINFOEXW: Level, 4 bytes de relleno
# en 64 bits y los tres primeros campos de WTSINFOEX_LEVEL1_W.
class WTSINFOEX(C.Structure):
    _fields_=[('Level',C.c_ulong),('pad',C.c_ulong),('SessionId',C.c_ulong),('SessionState',C.c_int),('SessionFlags',C.c_long)]
def wts_locked():
    # SessionFlags != 1 (0 bloqueada, 0xFFFFFFFF desconocido) es bloqueo.
    # Cualquier fallo al consultar también se trata como bloqueo.
    p=C.c_void_p();n=C.c_ulong(0)
    try:
        if not wt.WTSQuerySessionInformationW(None,0xFFFFFFFF,25,C.byref(p),C.byref(n)) or not p.value or n.value<16:
            return True
        return C.cast(p,C.POINTER(WTSINFOEX)).contents.SessionFlags!=1
    except Exception:
        return True
    finally:
        if p.value:wt.WTSFreeMemory(p)
def session_locked():
    # Bloqueada si WTS lo indica (señal fiable) O si no se puede abrir el
    # escritorio de entrada o su nombre no es «Default». Cualquier fallo
    # al consultar se trata como bloqueo: mejor no molestar que abrir
    # ventanas sobre la pantalla de bloqueo.
    if wts_locked():
        return True
    desktop=u.OpenInputDesktop(0,False,0x0001) # DESKTOP_READOBJECTS
    if not desktop:
        return True
    try:
        return desktop_name(desktop)!='Default'
    except Exception:
        return True
    finally:
        u.CloseDesktop(desktop)
def check_fullscreen():
    # El estado 2/3/4 puede ser transitorio (p. ej. al cerrarse el
    # selector): se reintenta hasta 3 s antes de no molestar.
    end=time.time()+3
    while True:
        st=C.c_int();C.WinDLL('shell32').SHQueryUserNotificationState(C.byref(st))
        if st.value not in(2,3,4) or time.time()>=end:
            print('estado usuario',st.value);break
        time.sleep(.1)
    if st.value in(2,3,4):sys.exit('pantalla completa: no molesto')
    # El estado 1 (QUNS_NOT_PRESENT) no basta por sí solo: se ha visto en
    # sesiones desbloqueadas. La sesión bloqueada se confirma por el
    # escritorio de entrada, que es la señal fiable.
    if session_locked():sys.exit('sesión bloqueada: desbloquea Windows y repite')
# Salida literal completa de cada ejecución en target\e2e\salida-<fecha-hora>.txt
# (target está ignorado por git), además de la consola: stdout y stderr.
here=os.path.dirname(os.path.abspath(__file__));out=os.path.join(os.path.dirname(here),'target','e2e');os.makedirs(out,exist_ok=True)
_log=open(os.path.join(out,'salida-'+time.strftime('%Y-%m-%d-%H%M%S')+'.txt'),'w',encoding='utf-8',errors='replace')
class _Tee:
    def __init__(self,orig):self.orig=orig
    def write(self,s):
        self.orig.write(s);_log.write(s);_log.flush();return len(s)
    def flush(self):self.orig.flush();_log.flush()
    def __getattr__(self,k):return getattr(self.orig,k)
sys.stdout=_Tee(sys.stdout);sys.stderr=_Tee(sys.stderr)
check_fullscreen()
CLIPBOARD='--portapapeles' in sys.argv[1:];_exe_args=[a for a in sys.argv[1:] if a!='--portapapeles'];exe=os.path.abspath(_exe_args[0] if _exe_args else os.path.join(os.path.dirname(here),'target','release','localcompanion.exe'));data=os.path.join(out,'data');shutil.rmtree(data,ignore_errors=True);os.makedirs(data)
def grab(h):
    # Captura en memoria con PrintWindow (BGRA, arriba-abajo); no toca disco.
    r=W.RECT();u.GetWindowRect(h,C.byref(r));w,hh=r.right-r.left,r.bottom-r.top;s=u.GetDC(None);d=g.CreateCompatibleDC(s);b=g.CreateCompatibleBitmap(s,w,hh);g.SelectObject(d,b);u.PrintWindow(h,d,PW_RENDERFULLCONTENT)
    bi=struct.pack('<IiiHHIIiiII',40,w,-hh,1,32,0,0,0,0,0,0)+b'\0'*16;buf=C.create_string_buffer(w*hh*4);g.GetDIBits(d,b,0,hh,buf,bi,0);return w,hh,buf.raw
def px(img,x,y):
    w,h,p=img;i=(y*w+x)*4;return p[i:i+4]
def shot(h,name):
    w,hh,p=grab(h)
    rgb=bytearray(w*hh*3);rgb[0::3]=p[2::4];rgb[1::3]=p[1::4];rgb[2::3]=p[0::4]
    c=lambda t,x:struct.pack('>I',len(x))+t+x+struct.pack('>I',zlib.crc32(t+x))
    open(os.path.join(out,name),'wb').write(b'\x89PNG\r\n\x1a\n'+c(b'IHDR',struct.pack('>IIBBBBB',w,hh,8,2,0,0,0))+c(b'IDAT',zlib.compress(b''.join(b'\0'+bytes(rgb[i*w*3:(i+1)*w*3]) for i in range(hh))))+c(b'IEND',b''))
reqs=[];search_reqs=[];ANS="## Seat Ibiza (2021)\nEs un **Seat Ibiza** de quinta generación, acabado `FR`.\n\n- Motor probable: **1.0 TSI** de 110 CV\n- Precio de segunda mano: 14.000–17.000 €\n\n1. Mira la matrícula\n2. Consulta https://www.seat.es para más datos 🚗\n";SEARCH_ANS="Respuesta tras buscar: la capital de Francia es París[1].\n";VS_ANS="El editor es **Visual Studio** y sirve para programar.\n";UNV_ANS="Probablemente es esto[?].\n"
class Hd(BaseHTTPRequestHandler):
    protocol_version='HTTP/1.1'
    def log_message(s,*a):pass
    def js(s,c,o):
        b=json.dumps(o).encode();s.send_response(c);s.send_header('Content-Length',str(len(b)));s.end_headers();s.wfile.write(b)
    def do_GET(s):s.js(200,{"data":[{"id":"vis","architecture":{"input_modalities":["text","image"]}},{"id":"txt"},{"id":"decl","architecture":{"input_modalities":["text"]}},{"id":"falso","architecture":{"input_modalities":["text"]}},{"id":"unv","architecture":{"input_modalities":["text","image"]}}]})
    def do_POST(s):
        b=json.loads(s.rfile.read(int(s.headers['Content-Length'])));b['_auth']=s.headers.get('Authorization')
        if s.path.rstrip('/').endswith('/v2/search'):
            search_reqs.append(b);return s.js(200,{"success":True,"data":{"web":[{"title":"Capital de Francia","url":"https://ejemplo.test/paris","description":"La capital de Francia es París."}]}})
        reqs.append(b)
        # probe_vision envía un solo mensaje (el usuario); el chat, dos o más.
        m=b.get('model','');msgs=b.get('messages',[]);img=bool(msgs) and isinstance((msgs[1] if len(msgs)>1 else msgs[0]).get('content'),list)
        if m=='locked':return s.js(401,{"error":{"message":"Invalid API Key"}})
        if not b.get('stream',True):
            # probe_vision (llm.rs): sin streaming, con imagen. Solo vis y
            # falso la ven (falso declara solo texto, pero la sonda da 200).
            if m in('vis','falso'):return s.js(200,{"choices":[{"message":{"content":"rojo y azul"}}]})
            return s.js(500,{"error":{"message":"image input is not supported - hint: you may need to provide the mmproj"}})
        if m not in('vis','slow','vs','unv','falso') and img:return s.js(500,{"error":{"message":"image input is not supported - hint: you may need to provide the mmproj"}})
        if b.get('tools') and not any(m2.get('role')=='tool' for m2 in b['messages']):
            s.send_response(200);s.send_header('Transfer-Encoding','chunked');s.end_headers()
            def w(x):s.wfile.write(b'%x\r\n'%len(x)+x+b'\r\n');s.wfile.flush()
            try:
                w(('data: '+json.dumps({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"buscar_web","arguments":'{"consulta": "capital de Francia"}'}}]}}]})+'\n\n').encode())
                w(b'data: [DONE]\n\n');s.wfile.write(b'0\r\n\r\n')
            except OSError:reqs.append('closed')
            return
        # Tras el resultado de la herramienta se responde con la cita: la
        # última ronda de Rápido va sin `tools`, así que el discriminante
        # es el mensaje de herramienta, no la presencia de `tools`.
        text=SEARCH_ANS if any(m2.get('role')=='tool' for m2 in b['messages']) else (VS_ANS if m=='vs' else (UNV_ANS if m=='unv' else ANS))
        s.send_response(200);s.send_header('Transfer-Encoding','chunked');s.end_headers()
        def w(x):s.wfile.write(b'%x\r\n'%len(x)+x+b'\r\n');s.wfile.flush()
        n=600 if m=='slow' else 1
        try:
            for i in range(0,len(text)*n,4):
                w(('data: '+json.dumps({"choices":[{"delta":{"content":(text*n)[i:i+4]}}]})+'\n\n').encode());time.sleep(.005)
            w(b'data: [DONE]\n\n');s.wfile.write(b'0\r\n\r\n')
        except OSError:reqs.append('closed')
srv=ThreadingHTTPServer(('127.0.0.1',0),Hd);threading.Thread(target=srv.serve_forever,daemon=True).start()
def conf(m,**x):
    # Español fijado: las aserciones de texto de esta e2e son en español
    # y no deben depender del locale de la máquina (con «system»).
    json.dump({"endpoint":f"http://127.0.0.1:{srv.server_port}/v1","model":m,"hotkey":"","ui_language":"es",**x},open(os.path.join(data,'config.json'),'w'))
ok=True
def check(n,c,extra=''):
    global ok;ok&=bool(c)
    try:print('OK  ' if c else 'FAIL',n,extra if not c else '',flush=True)
    except UnicodeEncodeError:print('OK  ' if c else 'FAIL',n,extra.encode('ascii','backslashreplace').decode('ascii') if not c else '',flush=True)
DEADLINE=time.time()+240 # Límite global de 240 s: cierra todo y falla con mensaje claro.
def wait(f,t=8):
    e=time.time()+t
    while time.time()<e:
        if time.time()>DEADLINE:
            for p in(globals().get('app'),globals().get('tk'),globals().get('tk2'),globals().get('tk3')):
                if p is not None:p.kill()
            sys.exit('TIEMPO AGOTADO: límite global de 240 s alcanzado; cerrando todo')
        r=f()
        if r:return r
        time.sleep(.03)
    return None
def wait_exact_file(path,expected,t=8):
    # Espera hasta `t` s a que `path` exista con exactamente `expected`:
    # el diálogo de Windows crea un fichero de prueba efímero que borra
    # y la app escribe el PNG en segundo plano (write_atomic), así que
    # `os.path.isfile` puede dar True antes de que el contenido exista.
    # Tolera OSError en cada intento y devuelve (ok, diagnóstico)
    # distinguiendo «no existe», «vacío» y «contenido distinto».
    fin=time.time()+t;diag='no existe'
    while time.time()<fin:
        try:
            with open(path,'rb') as f:d=f.read()
        except FileNotFoundError:
            diag='no existe';time.sleep(.03);continue
        except OSError as e:
            diag=f'no legible: {e}';time.sleep(.03);continue
        if d==expected:return True,''
        diag='vacío' if not d else f'contenido distinto ({len(d)} != {len(expected)} bytes)'
        time.sleep(.03)
    return False,diag
def png_dims(data):
    # (ancho, alto) solo si el PNG está completo: cabecera válida,
    # IHDR de 13 bytes, chunks sin truncar y un IEND final. Devuelve
    # None si falta algo: `write_unique_png` crea el fichero vacío
    # antes de escribir, así que un `read()[16:20]` a mitad de
    # escritura podría lanzar o leer un ancho sin sentido.
    try:
        if len(data)<33 or data[:8]!=b'\x89PNG\r\n\x1a\n':return None
        ln,typ=struct.unpack('>I4s',data[8:16])
        if typ!=b'IHDR' or ln!=13:return None
        w,h=struct.unpack('>II',data[16:24])
        if w<=0 or h<=0:return None
        pos=8
        while pos+8<=len(data):
            ln=struct.unpack('>I',data[pos:pos+4])[0];typ=data[pos+4:pos+8]
            if ln>len(data)-(pos+8+4):return None
            pos+=8+ln+4
            if typ==b'IEND':return w,h
        return None
    except (struct.error,IndexError):return None
def complete_png_file(path,min_width=0):
    # Dimensiones si `path` es un PNG completo con ancho > min_width.
    try:d=open(path,'rb').read()
    except OSError:return None
    dims=png_dims(d)
    return dims if dims and dims[0]>min_width else None
def wait_complete_png(path,min_width=0,t=8):
    # Espera a un PNG completo (ver `png_dims`), tolerando OSError;
    # devuelve (ok, diagnóstico o «ancho x alto»).
    fin=time.time()+t;diag='no existe'
    while time.time()<fin:
        try:d=open(path,'rb').read()
        except FileNotFoundError:diag='no existe';time.sleep(.03);continue
        except OSError as e:diag=f'no legible: {e}';time.sleep(.03);continue
        dims=png_dims(d)
        if dims is None:diag='PNG incompleto o sin IEND'
        elif dims[0]<=min_width:diag=f'ancho {dims[0]} <= {min_width}'
        else:return True,f'{dims[0]}x{dims[1]}'
        time.sleep(.03)
    return False,diag
def window_pid(h):
    p=C.c_uint();u.GetWindowThreadProcessId(h,C.byref(p));return p.value
def app_pid():
    # PID de la app de prueba *actual*: `app` se reasigna al reiniciarla.
    a=globals().get('app')
    return a.pid if a is not None else None
def find_top(cls=None,title=None,pid=None):
    # Única búsqueda de nivel superior: recorre con FindWindowExW y
    # acepta solo ventanas del PID pedido (por defecto, el de la app
    # de prueba actual). Nunca una ventana del usuario ni de otra
    # instancia, aunque la clase o el título coincidan.
    if pid is None:pid=app_pid()
    out=[];prev=None
    while True:
        nxt=u.FindWindowExW(None,prev,cls,title)
        if not nxt:return out
        prev=nxt
        if pid is not None and window_pid(nxt)!=pid:continue
        out.append(nxt)
    return out
def find_one(cls=None,title=None,pid=None):
    r=find_top(cls,title,pid);return r[0] if r else None
# Limpieza siempre: `atexit` también corre si el `Popen` de la app
# falla (sin esto la ventana LCTestTarget quedaría abierta) o si una
# excepción sale del bloque try principal.
def _cleanup_test_processes():
    try:
        _tk=globals().get('tk')
        if _tk is not None and _tk.poll() is None:
            for _h in find_top(title='LCTestTarget',pid=_tk.pid):
                try:u.PostMessageW(_h,WM_CLOSE,0,0)
                except Exception:pass
    except Exception:pass
    for _p in(globals().get('app'),globals().get('tk'),globals().get('tk2'),globals().get('tk3')):
        if _p is not None:
            try:
                if _p.poll() is None:_p.kill()
            except Exception:pass
    shutil.rmtree(data,ignore_errors=True)
atexit.register(_cleanup_test_processes)
if '--selftest-dialogo' not in sys.argv[1:]:
    tk=subprocess.Popen([sys.executable,'-c',"import ctypes;ctypes.windll.shcore.SetProcessDpiAwareness(2)\nimport tkinter as t;r=t.Tk();r.title('LCTestTarget');r.geometry('520x220+300+300');r.attributes('-topmost',1)\nt.Label(r,text='Error E0599: metodo no encontrado\\nFactura 48213  Total 129,95',font=('Segoe UI',16),bg='white').pack(expand=1,fill='both');r.mainloop()"])
    # save_dir dentro de los datos de prueba desde el arranque: sin él,
    # la app caería en Imágenes + LocalCompanion al Guardar/Guardar como.
    conf('vis',save_dir=os.path.join(data,'guardados'));t0=time.time();app=subprocess.Popen([exe],env={**os.environ,'LOCALCOMPANION_DATA':data})
    main=wait(lambda:find_one('LocalCompanionMain','LocalCompanion-test'));print('arranque ms',round((time.time()-t0)*1000))
    tg=wait(lambda:find_one(title='LCTestTarget',pid=tk.pid));time.sleep(.5)
    vx,vy=u.GetSystemMetrics(SM_XVIRTUALSCREEN),u.GetSystemMetrics(SM_YVIRTUALSCREEN);r=W.RECT();u.GetWindowRect(tg,C.byref(r));R=(r.left+10-vx,r.top+35-vy,r.right-10-vx,r.bottom-10-vy)
    class MC(C.Structure):_fields_=[('cb',C.c_uint),('f',C.c_uint)]+[(f'x{i}',C.c_size_t) for i in range(8)]+[('priv',C.c_size_t)]
    def mem(tag):
        m=MC();m.cb=C.sizeof(m);C.WinDLL('psapi').GetProcessMemoryInfo(C.c_void_p(int(app._handle)),C.byref(m),m.cb);print(f'memoria {tag}: WS {m.x1/1048576:.1f} MB, privada {m.priv/1048576:.1f} MB, pico privada {m.x7/1048576:.1f} MB (PeakPagefileUsage)')
    mem('reposo')
def refresh_main():
    # Tras cada reinicio de `app` el HWND de la instancia anterior queda
    # obsoleto: `capture()` y la bandeja deben usar siempre la actual.
    global main
    main=wait(lambda:find_one('LocalCompanionMain','LocalCompanion-test'))
    return main
ov=lambda:find_one('LocalCompanionOverlay')
def chat():
    # La más alta visible en orden Z: una cerrada sin borrador queda
    # oculta en memoria y `FindWindowExW` podría devolverla primero.
    return next((h for h in find_top('LocalCompanionChat') if u.IsWindowVisible(h)),None)
vis=lambda:chat() is not None
L=lambda x,y:(y&0xffff)<<16|(x&0xffff)
def norm(a,b):return (min(a[0],b[0]),min(a[1],b[1]),max(a[0],b[0]),max(a[1],b[1]))
def outside_diff(before,after,sel,infl=3):
    # Todas las filas fuera de la selección inflada infl px deben ser idénticas
    # a las de antes del arrastre (solo se comparan los 3 bytes de color).
    # Devuelve (recuento de píxeles distintos, (x,y) del primero) sin contenido.
    # Primero se comparan tramos completos de filas (o de segmentos) en C
    # con rebanadas de paso 4 por canal; solo si un tramo difiere se baja
    # a píxel para contar y localizar el primero.
    w,h,p=before
    if (w,h)!=(after[0],after[1]):return w*h,(0,0)
    q=after[2];x0=max(0,sel[0]-infl);y0=max(0,sel[1]-infl);x1=min(w,sel[2]+infl);y1=min(h,sel[3]+infl)
    n=0;first=None
    for y in range(h):
        base=y*w*4
        segs=[(0,w)] if y<y0 or y>=y1 else [(0,x0),(x1,w)]
        for a,b in segs:
            if b<=a:continue
            if all(p[base+a*4+k:base+b*4:4]==q[base+a*4+k:base+b*4:4] for k in range(3)):continue
            for x in range(a,b):
                i=base+x*4
                if p[i:i+3]!=q[i:i+3]:
                    n+=1
                    if first is None:first=(x,y)
    return n,first
def close_visible_chats():
    # Cierra con WM_CLOSE las consultas visibles (cerrar para la
    # respuesta en curso) y espera a que no quede ninguna visible: sin
    # borrador quedan ocultas reutilizables y con borrador se destruyen;
    # no se espera a la destrucción de 60 s de las ocultas.
    for _ in range(3):
        visible=[h for h in find_top('LocalCompanionChat') if u.IsWindowVisible(h)]
        if not visible:return True
        for h in visible:u.PostMessageW(h,WM_CLOSE,0,0)
        if wait(lambda:not any(u.IsWindowVisible(h) for h in find_top('LocalCompanionChat')),t=3):return True
    return not any(u.IsWindowVisible(h) for h in find_top('LocalCompanionChat'))
def capture(cancel=False,drag=False,rect=None,close_prev=True):
    check_fullscreen()
    if time.time()>DEADLINE:sys.exit('TIEMPO AGOTADO: límite global de 240 s alcanzado; cerrando todo')
    # `cancel` no cierra: hay que comprobar que la anterior reaparece
    # al cancelar. Los casos «varias: …» desactivan `close_prev`.
    if close_prev and not cancel:close_visible_chats()
    t=time.time();u.PostMessageW(main,WM_APP_CAPTURE,0,0);o=wait(ov);ms=round((time.time()-t)*1000)
    if cancel:u.PostMessageW(o,WM_KEYDOWN,VK_ESCAPE,0);return wait(lambda:not ov())
    if rect is None:rect=R
    if drag:
        u.UpdateWindow(o);before=grab(o);mem('selector abierto')
        pts=[(rect[0],rect[1]),(rect[0]+30,rect[1]+20),(rect[2]-25,rect[3]-20),(rect[0]-25,rect[1]-15),(rect[2],rect[3])]
        u.PostMessageW(o,WM_LBUTTONDOWN,1,L(*pts[0]));time.sleep(.08)
        u.PostMessageW(o,WM_MOUSEMOVE,1,L(*pts[1]));time.sleep(.08);u.UpdateWindow(o);mid=grab(o)
        nd,first=outside_diff(before,mid,norm(pts[0],pts[1]))
        check('selector: tras movimiento intermedio, fuera no cambia',nd==0,f'{nd} píxeles distintos, primero en {first}')
        for p in pts[2:]:u.PostMessageW(o,WM_MOUSEMOVE,1,L(*p));time.sleep(.08)
        time.sleep(.25);u.UpdateWindow(o);after=grab(o)
        nd,first=outside_diff(before,after,norm(pts[0],pts[-1]))
        check('selector: tras el arrastre, fuera de la selección no cambia',nd==0,f'{nd} píxeles distintos, primero en {first}')
        inside=((R[0]+R[2])//2,(R[1]+R[3])//2);fb,fa=px(before,*inside),px(after,*inside)
        check('selector: dentro sin oscurecer',sum(fa[:3])>=sum(fb[:3]) and (sum(fa[:3])>sum(fb[:3]) or fb[:3]==b'\x00\x00\x00'),f'{fb} vs {fa}')
    else:
        u.PostMessageW(o,WM_LBUTTONDOWN,1,L(rect[0],rect[1]));u.PostMessageW(o,WM_MOUSEMOVE,1,L(rect[2],rect[3]))
    u.PostMessageW(o,WM_LBUTTONUP,0,L(rect[2],rect[3]));wait(lambda:not ov());wait(vis);return ms
def txt(h):
    n=u.SendMessageW(h,WM_GETTEXTLENGTH,0,None);b=C.create_unicode_buffer(n+1);u.SendMessageW(h,WM_GETTEXT,n+1,b);return b.value
view=lambda:txt(u.FindWindowExW(chat(),None,'RICHEDIT50W',None));inp=lambda:u.FindWindowExW(chat(),None,'Edit',None)
def button(i):
    h=None
    for _ in range(i+1):h=u.FindWindowExW(chat(),h,'Button',None)
    return h
idle=lambda:txt(button(0))=='Enviar'
def ask(t):u.SendMessageW(inp(),WM_SETTEXT,0,C.create_unicode_buffer(t));u.PostMessageW(inp(),WM_KEYDOWN,VK_RETURN,0)
def children(h,cls):
    out=[];prev=None
    while True:
        nxt=u.FindWindowExW(h,prev,cls,None)
        if not nxt:return out
        out.append(nxt);prev=nxt
def by_text(h,cls,text):return next((c for c in children(h,cls) if txt(c)==text),None)
def click_by_text(h,cls,text,cid=None):
    # Pulsado por texto con guarda: si `by_text` no encuentra el botón
    # se registra FAIL y se sigue (no se envía nada a un HWND nulo).
    b=by_text(h,cls,text)
    if not b:
        check(f'pulsar {text!r} localizado',False,f'{cls} en {h} sin texto {text!r}')
        return False
    if cid is None:cid=u.GetDlgCtrlID(b)
    u.PostMessageW(h,WM_COMMAND,BN_CLICKED<<16|int(cid),b)
    return True
def window_owner(h):return u.GetWindow(h,GW_OWNER)
def class_of(h):
    buf=C.create_unicode_buffer(256);u.GetClassNameW(h,buf,256);return buf.value
def descendants(h):
    # Todos los descendientes, en orden de enumeración: `children` solo
    # ve hijos directos y en el diálogo moderno el Edit y la casilla
    # están anidados en DUIViewWndClassName/DirectUIHWND/…
    out=[]
    for c in children(h,None):
        out.append(c);out.extend(descendants(c))
    return out
def find_file_dialog(owner=None,pid=None):
    # Solo diálogos visibles de clase `#32770` de ESTE proceso (el PID
    # actual de la app de prueba si no se da) y con el chat como
    # propietario: nunca el Explorador (`CabinetWClass`) ni un diálogo
    # de otra aplicación o de otra instancia. Se revisan todos los
    # candidatos: no se sale en el primero que no sirva.
    return next((h for h in find_top('#32770',pid=pid) if u.IsWindowVisible(h) and (owner is None or window_owner(h)==owner)),None)
def filename_edit(dlg):
    # El Edit del nombre vive dentro de su ComboBox y arranca con el
    # nombre sugerido: un nombre de fichero `.png` sin ruta ni `*`.
    # La barra de dirección muestra una ruta y el filtro, `PNG (*.png)`.
    for h in descendants(dlg):
        if class_of(h)=='ComboBox':
            edits=children(h,'Edit')
            if edits and edits[0]:
                t=txt(edits[0])
                if t.lower().endswith('.png') and '*' not in t and '\\' not in t and '/' not in t:
                    return edits[0]
    return None
def dialog_buttons(dlg):return [h for h in descendants(dlg) if class_of(h)=='Button']
def dialog_checkboxes(dlg):
    out=[]
    for h in dialog_buttons(dlg):
        # BS_TYPEMASK (0xF): 2=BS_CHECKBOX, 3=BS_AUTOCHECKBOX. No vale
        # comparar con BS_AUTOCHECKBOX directamente: 9 es
        # BS_AUTORADIOBUTTON y 0xB es owner-draw. Entre las casillas,
        # solo la de «por defecto»: no se marca ninguna otra.
        if (u.GetWindowLongW(h,GWL_STYLE)&BS_TYPEMASK) in (2,3) and 'por defecto' in txt(h).lower():
            out.append(h)
    return out
def diagnose_dialog(dlg):
    return ' | '.join(f'{class_of(h)}:{u.GetDlgCtrlID(h)}:{txt(h)!r}' for h in descendants(dlg))
def press_dialog_id(dlg,cid):
    for b in dialog_buttons(dlg):
        if u.GetDlgCtrlID(b)==cid:
            u.PostMessageW(dlg,WM_COMMAND,BN_CLICKED<<16|cid,b);return True
    return False
def close_dialog(dlg):
    # Cierra con IDCANCEL y espera a que desaparezca: si algo falla con
    # el diálogo abierto, el resto de la e2e puede seguir.
    if not dlg or not u.IsWindow(dlg):return True
    press_dialog_id(dlg,IDCANCEL)
    return bool(wait(lambda:not u.IsWindow(dlg) or not u.IsWindowVisible(dlg),t=3))
# Portapapeles (solo con --portapapeles): leer sin vaciar, con el HWND
# del chat como dueño.
u.OpenClipboard.argtypes=[C.c_void_p];u.OpenClipboard.restype=C.c_bool
u.CloseClipboard.restype=C.c_bool;u.GetClipboardData.argtypes=[C.c_uint];u.GetClipboardData.restype=C.c_void_p
u.RegisterClipboardFormatW.argtypes=[C.c_wchar_p];u.RegisterClipboardFormatW.restype=C.c_uint
k.GlobalLock.argtypes=[C.c_void_p];k.GlobalLock.restype=C.c_void_p;k.GlobalUnlock.argtypes=[C.c_void_p];k.GlobalSize.argtypes=[C.c_void_p];k.GlobalSize.restype=C.c_size_t
def clipboard_bytes(fmt):
    h=u.GetClipboardData(fmt)
    if not h:return None
    p=k.GlobalLock(h);n=k.GlobalSize(h);data=C.string_at(p,n) if p else b'';k.GlobalUnlock(h);return data
def dib_info(data):
    # BITMAPINFOHEADER (40 bytes): ancho y alto; filas de abajo arriba si
    # el alto es positivo. Devuelve (ancho, alto, píxel RGB(x, y) de arriba).
    w,h=struct.unpack('<ii',data[4:12]);hh=abs(h)
    def px(x,y):
        row=hh-1-y if h>0 else y;i=40+(row*w+x)*4;return tuple(data[i:i+3][::-1])
    return w,hh,px
def png_pixels(data):
    # PNG de 8 bits, RGB/RGBA, sin interlazo: basta para lo que guarda
    # `image.rs` y para lo que se lee del portapapeles.
    pos=8;idat=b'';w=hh=ct=None
    while pos<len(data):
        ln,typ=struct.unpack('>I4s',data[pos:pos+8]);body=data[pos+8:pos+8+ln];pos+=12+ln
        if typ==b'IHDR':w,hh,_,ct,_,_,_=struct.unpack('>IIBBBBB',body)
        elif typ==b'IDAT':idat+=body
        elif typ==b'IEND':break
    bpp=3 if ct==2 else 4;raw=zlib.decompress(idat);stride=w*bpp;rows=[];prev=bytearray(stride);off=0
    for _ in range(hh):
        f=raw[off];off+=1;line=bytearray(raw[off:off+stride]);off+=stride
        for i in range(stride):
            a=line[i-bpp] if i>=bpp else 0;b=prev[i];c=prev[i-bpp] if i>=bpp else 0
            if f==1:line[i]=(line[i]+a)&255
            elif f==2:line[i]=(line[i]+b)&255
            elif f==3:line[i]=(line[i]+(a+b)//2)&255
            elif f==4:
                # Paeth: se elige el predictor de menor distancia
                # (pa, pb, pc); en empate gana a, luego b.
                p=a+b-c;pa=abs(p-a);pb=abs(p-b);pc=abs(p-c);line[i]=(line[i]+(a if pa<=pb and pa<=pc else b if pb<=pc else c))&255
        rows.append(bytes(line));prev=line
    def px(x,y):
        i=x*bpp;return tuple(rows[y][i:i+3])
    return w,hh,px
def clipboard_corners():
    # Abre el portapapeles solo para leer: no lo vacía ni lo cierra
    # para otros; al cerrar, el contenido queda intacto.
    if not u.OpenClipboard(chat()):return None
    try:
        dib=clipboard_bytes(8) # CF_DIB (2 es CF_BITMAP)
        fmt=u.RegisterClipboardFormatW('PNG');png=clipboard_bytes(fmt) if fmt else None
    finally:u.CloseClipboard()
    if not dib or not png:return None
    dw,dh,dpx=dib_info(dib);pw,ph,ppx=png_pixels(png)
    corners=lambda f,w,h:[f(0,0),f(w-1,0),f(0,h-1),f(w-1,h-1)]
    return (dw,dh)==(pw,ph) and corners(dpx,dw,dh)==corners(ppx,pw,ph),corners(dpx,dw,dh),(dw,dh),(pw,ph)
def png_corners(data):
    w,h,px=png_pixels(data);return w,h,[px(0,0),px(w-1,0),px(0,h-1),px(w-1,h-1)]
def model_combo(st):
    # El combo de modelo contiene los ids del servidor simulado
    # (vis, txt, decl, falso, unv): se reconoce por «vis», no por ser
    # el primer COMBOBOX (el de idioma también es hijo directo).
    for c in children(st,'COMBOBOX'):
        if u.SendMessageW(c,CB_FINDSTRINGEXACT,0xFFFFFFFF,C.create_unicode_buffer('vis'))>=0:return c
    return None
def set_model(st,name):
    # Busca la entrada por su texto, nunca por un índice fijo. El
    # combo puede no tener «vis» hasta que la lista llega por la
    # red (WM_APP_MODELS), así que se espera por condición; si se
    # agota, se marca FALLO sin tocar el control.
    model=wait(lambda:model_combo(st))
    if not model:check(f'ajustes: modelo {name} encontrado en la lista',False,'combo de modelo no localizado');return
    idx=u.SendMessageW(model,CB_FINDSTRINGEXACT,0xFFFFFFFF,C.create_unicode_buffer(name))
    if idx<0:
        for i in range(u.SendMessageW(model,CB_GETCOUNT,0,0)):
            buf=C.create_unicode_buffer(u.SendMessageW(model,CB_GETLBTEXTLEN,i,0)+1);u.SendMessageW(model,CB_GETLBTEXT,i,buf)
            if buf.value==name:idx=i;break
    check(f'ajustes: modelo {name} encontrado en la lista',idx>=0,str(idx))
    u.SendMessageW(model,CB_SETCURSEL,idx,0);time.sleep(.05)
    u.PostMessageW(st,WM_COMMAND,CBN_SELCHANGE<<16,model) # WM_COMMAND / CBN_SELCHANGE (settings.rs)
def lang_combo(st):
    # El combo de idioma (en «Captura y chat») contiene «English»:
    # se reconoce por esa entrada, no por tener 4 (el de modelo
    # podría tener el mismo recuento).
    for c in children(st,'COMBOBOX'):
        if u.SendMessageW(c,CB_FINDSTRINGEXACT,0xFFFFFFFF,C.create_unicode_buffer('English'))>=0:return c
    return None
def set_language(st,name):
    # Busca por texto, nunca por un índice fijo.
    lc=lang_combo(st)
    if not lc:return False
    idx=u.SendMessageW(lc,CB_FINDSTRINGEXACT,0xFFFFFFFF,C.create_unicode_buffer(name))
    if idx<0:return False
    u.SendMessageW(lc,CB_SETCURSEL,idx,0);time.sleep(.05)
    u.PostMessageW(st,WM_COMMAND,CBN_SELCHANGE<<16,lc);return True
def vision_card(st):
    # La tarjeta de visión (clase LocalCompanionVisionCard): su texto es el
    # título; el origen (comprobado/declarado) solo se dibuja, no es texto.
    return next((c for c in children(st,'LocalCompanionVisionCard')),None)
# RichEdit: selección con EM_SETSEL (sin punteros; EM_EXSETSEL y
# EM_STREAMOUT llevan punteros/callbacks que no se traducen entre
# procesos con SendMessage). El destino del enlace HYPERLINK no se
# comprueba aquí: no se puede pasar un callback EDITSTREAM entre
# procesos, y ya lo cubre el test de Rust
# chat::tests::field_destination_preserves_encoded_search_destinations,
# que usa RichEdit real en el mismo proceso.
EM_SETSEL=177
u.GetDlgCtrlID.argtypes=[C.c_void_p];u.GetDlgCtrlID.restype=C.c_uint
def sel_btn_hwnd():
    return by_text(chat(),'Button','Buscar en el navegador')
# Botón «Traducir» (ID_TRANSLATE=14, src/chat.rs): sin WS_VISIBLE al
# crear; layout() lo muestra solo cuando el OCR detecta otro idioma.
tr_btn=lambda:by_text(chat(),'Button','Traducir')
tr_visible=lambda:bool(tr_btn()) and u.IsWindowVisible(tr_btn())
# «Seleccionar texto» (ID_SELECT_TEXT=24, src/chat.rs): sustituye la
# vista de conversación por el RichEdit plano (el segundo RICHEDIT50W
# del chat). «Volver» (25) y «Copiar todo» (26) viven en esa vista.
sel_text_btn=lambda:by_text(chat(),'Button','Seleccionar texto')
def richedits(h):return children(h,'RICHEDIT50W')
text_view_hwnd=lambda:richedits(chat())[1] if len(richedits(chat()))>1 else None
text_view_visible=lambda:bool(text_view_hwnd()) and u.IsWindowVisible(text_view_hwnd())
text_view_text=lambda:txt(text_view_hwnd()) if text_view_hwnd() else ''
def set_selection(cpmin,cpmax):
    return u.SendMessageW(u.FindWindowExW(chat(),None,'RICHEDIT50W',None),EM_SETSEL,cpmin,cpmax)
class MENUITEMINFOW(C.Structure):
    _fields_=[('cbSize',C.c_uint),('fMask',C.c_uint),('fType',C.c_uint),('fState',C.c_uint),('wID',C.c_uint),('hSubMenu',C.c_void_p),('hbmpChecked',C.c_void_p),('hbmpUnchecked',C.c_void_p),('dwItemData',C.c_size_t),('dwTypeData',C.c_wchar_p),('cch',C.c_uint),('hbmpItem',C.c_void_p)]
u.GetMenuItemCount.argtypes=[C.c_void_p];u.GetMenuItemCount.restype=C.c_int
u.GetMenuItemInfoW.argtypes=[C.c_void_p,C.c_uint,C.c_uint,C.POINTER(MENUITEMINFOW)];u.GetMenuItemInfoW.restype=C.c_bool
def menu_info(hmenu,pos):
    mi=MENUITEMINFOW();mi.cbSize=C.sizeof(mi);mi.fMask=MIIM_STATE|MIIM_ID|MIIM_SUBMENU|MIIM_FTYPE
    return mi if u.GetMenuItemInfoW(hmenu,pos,True,C.byref(mi)) else None
def highlighted_pos(hmenu):
    # Fila resaltada (MFS_HILITE), leída de la app: no se cuenta pulsaciones.
    for i in range(u.GetMenuItemCount(hmenu)):
        mi=menu_info(hmenu,i)
        if mi and mi.fState & MFS_HILITE:return i
    return None
def wait_highlighted(hmenu,target,timeout=2.0):
    e=time.time()+timeout
    while time.time()<e:
        if highlighted_pos(hmenu)==target:return True
        time.sleep(.05)
    return highlighted_pos(hmenu)==target
def press_and_highlight(hwin,hmenu,target,max_press,tecla=VK_DOWN):
    # Pulsa `tecla` hasta que el resaltado sea `target` (o se agote el
    # máximo): Windows puede resaltar filas deshabilitadas, así que la
    # cuenta de pulsaciones no es fiable. Con VK_UP desde la primera
    # fila se llega a la última dando la vuelta, sin recorrer todas.
    for _ in range(max_press+1):
        if wait_highlighted(hmenu,target,timeout=.6):return True
        u.PostMessageW(hwin,WM_KEYDOWN,tecla,0);time.sleep(.25)
    return wait_highlighted(hmenu,target,timeout=.6)
def menu_windows():return find_top('#32768')
def card_title(st):
    c=vision_card(st);return txt(c) if c else ''
def read_cfg():
    # La escritura de `config.json` pasa por `write_atomic` (renombre), así que el
    # JSON nunca queda a medias, pero la lectura puede coincidir con
    # el reemplazo o un bloqueo transitorio: se reintenta y, si al
    # final no se pudo leer, se devuelve {} para que los `check` que
    # lo usan en sus argumentos fallen con diagnóstico en vez de
    # lanzar y abortar toda la e2e.
    for _ in range(30):
        try:return json.load(open(os.path.join(data,'config.json'),encoding='utf8'))
        except (OSError,ValueError):time.sleep(.03)
    return {}
convs=lambda:[json.load(open(f,encoding='utf8')) for f in sorted(glob.glob(data+'/history/*.json'))]
u.SetWindowLongPtrW.argtypes=[C.c_void_p,C.c_int,C.c_ssize_t];u.SetWindowLongPtrW.restype=C.c_ssize_t
def selftest_dialog_search():
    # Árboles de ventanas falsas, fuera de pantalla y sin foco: valida
    # el filtrado por PID/propietario, la búsqueda recursiva y el Edit
    # del nombre sin abrir la e2e ni un diálogo real.
    def mk(parent,cls,text,style,id_=0):
        h=u.CreateWindowExW(0,cls,text,style,-2000,-2000,100,30,parent,None,None,None)
        if id_:u.SetWindowLongPtrW(h,GWLP_ID,id_)
        return h
    owner=mk(None,'Static','propietario',WS_POPUP|WS_VISIBLE);other=mk(None,'Static','otro',WS_POPUP|WS_VISIBLE)
    other_dlg=mk(other,'#32770','otro diálogo',WS_POPUP|WS_VISIBLE)
    dlg=mk(owner,'#32770','diálogo propio',WS_POPUP|WS_VISIBLE)
    addr=mk(dlg,'ComboBox','',WS_CHILD|WS_VISIBLE|WS_VSCROLL|2);addr_edit=children(addr,'Edit')[0]
    cont=mk(dlg,'Static','',WS_CHILD)
    name_cb=mk(cont,'ComboBox','',WS_CHILD|WS_VISIBLE|WS_VSCROLL|2);name_edit=children(name_cb,'Edit')[0]
    inner=mk(cont,'Static','',WS_CHILD);box=mk(inner,'Button','Usar como carpeta por defecto',WS_CHILD|WS_VISIBLE|BS_AUTOCHECKBOX)
    # Señuelos: autoradio (9) y owner-draw (0xB) con texto de «por
    # defecto», casilla sin ese texto y botón normal con ese texto.
    mk(cont,'Button','por defecto señuelo radio',WS_CHILD|WS_VISIBLE|9)
    mk(cont,'Button','por defecto señuelo owner-draw',WS_CHILD|WS_VISIBLE|0xB)
    mk(cont,'Button','Otra opción',WS_CHILD|WS_VISIBLE|2)
    mk(cont,'Button','por defecto señuelo push',WS_CHILD|WS_VISIBLE|0)
    ok_b=mk(cont,'Button','Guardar',WS_CHILD|WS_VISIBLE,IDOK);cancel_b=mk(cont,'Button','Cancelar',WS_CHILD|WS_VISIBLE,IDCANCEL)
    try:
        assert find_file_dialog(owner,os.getpid())==dlg, 'no se encuentra el diálogo propio'
        assert find_file_dialog(other,os.getpid())==other_dlg
        assert find_file_dialog(owner,999999) is None, 'el filtro de PID no rechaza'
        assert filename_edit(dlg)==name_edit, 'el Edit del nombre no es el último ComboBox'
        assert dialog_checkboxes(dlg)==[box], 'la casilla anidada no se encuentra'
        assert box in descendants(dlg) and name_edit in descendants(dlg), 'descendants no es recursivo'
        assert press_dialog_id(dlg,IDOK) and not press_dialog_id(dlg,99), 'pulsar por ID no localiza los botones'
        # Señuelo de la misma clase `#32770` en otro proceso, con el
        # mismo propietario: el filtro de PID debe excluirlo aunque
        # clase, título y propietario no lo distingan.
        decoy=subprocess.Popen([sys.executable,'-c',f"import ctypes,time;u=ctypes.windll.user32;u.CreateWindowExW.argtypes=[ctypes.c_uint,ctypes.c_wchar_p,ctypes.c_wchar_p,ctypes.c_uint,ctypes.c_int,ctypes.c_int,ctypes.c_int,ctypes.c_int,ctypes.c_void_p,ctypes.c_void_p,ctypes.c_void_p,ctypes.c_void_p];u.CreateWindowExW.restype=ctypes.c_void_p\nu.ShowWindow.argtypes=[ctypes.c_void_p,ctypes.c_int];h=u.CreateWindowExW(0,'#32770','diálogo señuelo',0x80000000|0x10000000,-2000,-2000,100,30,{owner},None,None,None)\nu.ShowWindow(h,5)\ntime.sleep(10)"])
        try:
            d=wait(lambda:find_one('#32770',pid=decoy.pid),t=5)
            assert d, 'no se localiza el señuelo por PID'
            assert d not in find_top('#32770',pid=os.getpid()), 'find_top no filtra por PID'
            # Windows oculta el popup ajeno hasta que el propietario se
            # activa, así que aquí solo se exige que no se confunda
            # con el diálogo propio (la visibilidad no se puede forzar).
            assert find_file_dialog(owner,os.getpid())==dlg, 'find_file_dialog acepta el señuelo de otro proceso'
        finally:decoy.kill()
        print('selftest diálogo OK')
    finally:
        for h in (dlg,other_dlg,owner,other):u.DestroyWindow(h)
if '--selftest-dialogo' in sys.argv[1:]:
    selftest_dialog_search()
    for _p in (globals().get('app'),globals().get('tk')):
        if _p is not None:_p.kill()
    sys.exit(0)
try:
    check('Esc cancela',capture(True,close_prev=False) and not vis())
    print('captura->overlay ms',capture(drag=True))
    check('respuesta con visión',wait(lambda:'para más datos' in view() and idle()),view());check('envía imagen',isinstance(reqs[-1]['messages'][1]['content'],list))
    check('markdown aplicado','**' not in view() and '##' not in view(),view());check('sin clave no hay cabecera',reqs[-1]['_auth'] is None)
    ask('¿Y cuánto consume?');check('segunda pregunta',wait(lambda:len(reqs)==2 and view().count('para más datos')==2 and idle()),view())
    check('contexto completo',[m['role'] for m in reqs[-1]['messages']]==['system','user','assistant','user'])
    time.sleep(.3);shot(chat(),'chat.png');c=convs();check('historial guardado',len(c)==1 and len(c[0]['messages'])==4);check('PNG guardado',len(glob.glob(data+'/history/*.png'))==1)
    # Guardar: con save_dir dentro de los datos de prueba (nunca Imágenes),
    # el botón «Guardar» escribe el original sin sobrescribir y sin diálogo.
    # «Guardar como…» se conduce con el diálogo real (abajo); «Copiar» solo
    # se comprueba presente y activado, salvo con --portapapeles.
    guardados=os.path.join(data,'guardados');conf('vis',save_dir=guardados)
    def save_btns():
        return {txt(b):b for b in children(chat(),'Button') if txt(b) in('Guardar','Guardar como…','Copiar')}
    check('fila de captura: Guardar/Guardar como…/Copiar presentes',wait(lambda:len(save_btns())==3),str(save_btns()))
    check('fila de captura: botones activados con captura',all(u.IsWindowEnabled(b) and u.GetDlgCtrlID(b)==i for b,i in ((save_btns().get('Guardar'),ID_SAVE),(save_btns().get('Guardar como…'),ID_SAVE_AS),(save_btns().get('Copiar'),ID_COPY_CAPTURE))),str({k:u.GetDlgCtrlID(v) for k,v in save_btns().items()}))
    def saved_pngs():return sorted(glob.glob(guardados+'/Captura *.png'))
    u.PostMessageW(chat(),WM_COMMAND,BN_CLICKED<<16|ID_SAVE,save_btns()['Guardar'])
    check('Guardar escribe PNG en save_dir',wait(lambda:len(saved_pngs())==1 and complete_png_file(saved_pngs()[0]) is not None),str(saved_pngs()))
    shot(chat(),'guardada.png') # Con el aviso «Guardada en …» en la barra de estado.
    try:ok_p,_=wait_complete_png(saved_pngs()[0]) if saved_pngs() else (False,'');primero=open(saved_pngs()[0],'rb').read() if ok_p and saved_pngs() else b''
    except OSError:primero=b''
    u.PostMessageW(chat(),WM_COMMAND,BN_CLICKED<<16|ID_SAVE,save_btns()['Guardar'])
    def _same_first():
        try:
            ps=saved_pngs()
            return len(ps)==2 and complete_png_file(ps[0]) is not None and complete_png_file(ps[1]) is not None and open(ps[0],'rb').read()==primero and open(ps[1],'rb').read()==primero
        except OSError:return False
    check('Guardar sin sobrescribir: segundo fichero distinto',wait(_same_first),str(saved_pngs()))
    check('Guardar: el aviso no pisa el historial',len(convs())==1)
    # «Guardar como…» con el diálogo real de Windows: se escribe una
    # ruta completa dentro de los datos de prueba y se acepta.
    def drive_save_as(target,default=False,expected=None):
        # Hipótesis (no hecho comprobado): poner el nombre antes de la
        # casilla puede dejar el diálogo con el nombre sugerido si el
        # diálogo aún se estaba construyendo. Por eso la casilla va
        # primero y el nombre se pone después, justo antes de IDOK, y
        # se confirma con WM_GETTEXT que el Edit contiene el destino.
        dlg=None
        try:
            u.PostMessageW(chat(),WM_COMMAND,BN_CLICKED<<16|ID_SAVE_AS,save_btns()['Guardar como…'])
            dlg=wait(lambda:find_file_dialog(chat()),t=6)
            if not dlg:return False,'sin diálogo de nuestro chat (filtro PID/propietario)'
            # Espera por condición a que el diálogo esté construido:
            # el Edit del nombre (con el nombre sugerido) debe existir.
            edit=wait(lambda:filename_edit(dlg),t=6)
            if not edit:return False,'Edit del nombre no localizado: '+diagnose_dialog(dlg)
            if default:
                boxes=wait(lambda:dialog_checkboxes(dlg),t=6)
                if not boxes:return False,'casilla no expuesta como Button hijo: '+diagnose_dialog(dlg)
                u.SendMessageW(boxes[0],BM_CLICK,0,0)
                if not wait(lambda:u.SendMessageW(boxes[0],BM_GETCHECK,0,0)==1,t=3):
                    return False,'la casilla no quedó marcada: '+diagnose_dialog(dlg)
            u.SendMessageW(edit,WM_SETTEXT,0,C.create_unicode_buffer(target))
            if txt(edit)!=target:return False,'el Edit del nombre no contiene la ruta destino: '+diagnose_dialog(dlg)
            if not press_dialog_id(dlg,IDOK):return False,'sin botón IDOK: '+diagnose_dialog(dlg)
            if expected is not None:
                # No basta `os.path.isfile`: el diálogo deja un fichero
                # de prueba efímero y la escritura real va en segundo
                # plano. Se exige el contenido exacto esperado.
                return wait_exact_file(target,expected,t=8)
            hallado=bool(wait(lambda:os.path.isfile(target),t=8))
            return hallado,'' if hallado else 'sin fichero tras IDOK'
        finally:
            if dlg and u.IsWindow(dlg) and u.IsWindowVisible(dlg):
                close_dialog(dlg)
    as_dir=os.path.join(data,'guardados-as');os.makedirs(as_dir,exist_ok=True)
    destino=os.path.join(as_dir,'mi captura.png')
    ok_save_as,diag_save_as=drive_save_as(destino,expected=primero)
    check('«Guardar como…» escribe en la ruta completa elegida',ok_save_as,diag_save_as or destino)
    destino2=os.path.join(as_dir,'con casilla.png')
    save_dir_previo=read_cfg().get('save_dir')
    ok_casilla,diag_casilla=drive_save_as(destino2,default=True,expected=primero)
    # La app escribe primero el PNG y después config.json: el fichero
    # puede existir antes de que `save_dir` quede guardado. Se espera
    # hasta 5 s tolerando una lectura fallida si el JSON está a medio
    # sustituir, sin soltar ninguna de las demás exigencias.
    def save_dir_actual():
        try:return read_cfg().get('save_dir')
        except Exception:return None
    ok_save_dir=bool(wait(lambda:save_dir_actual()==as_dir,t=5))
    # `ok_casilla` ya garantiza el contenido exacto de destino2
    # (wait_exact_file en drive_save_as): este check no relee el fichero.
    check('«Guardar como…» con casilla fija save_dir',
          ok_casilla and save_dir_previo!=as_dir and ok_save_dir,
          diag_casilla or str(save_dir_actual()))
    n_as=len(glob.glob(as_dir+'/*.png'))
    u.PostMessageW(chat(),WM_COMMAND,BN_CLICKED<<16|ID_SAVE_AS,save_btns()['Guardar como…'])
    dlg=wait(lambda:find_file_dialog(chat()),t=6)
    check('«Guardar como…» cancelar no escribe',bool(dlg) and press_dialog_id(dlg,IDCANCEL) and wait(lambda:not find_file_dialog(chat()) and vis(),t=6) and len(glob.glob(as_dir+'/*.png'))==n_as)
    if CLIPBOARD:
        u.PostMessageW(chat(),WM_COMMAND,BN_CLICKED<<16|ID_COPY_CAPTURE,save_btns()['Copiar'])
        ok_clip=wait(lambda:(clipboard_corners() or (False,))[0],t=6)
        clip=clipboard_corners()
        fw,fh,fc=png_corners(primero)
        check('Copiar: CF_DIB y PNG coinciden en dimensiones y esquinas',bool(ok_clip and clip),clip)
        check('Copiar: esquinas igualan al fichero guardado',bool(clip) and clip[1]==fc and clip[2]==(fw,fh) and clip[3]==(fw,fh),f'clip={clip} fichero={(fw,fh,fc)}')
    # Captura ancha (>1568 px): lo guardado debe ser el tamaño original
    # y debe existir `<id>-full.png` en el historial.
    if u.GetSystemMetrics(SM_CXVIRTUALSCREEN)>=1700:
        w3=min(1800,u.GetSystemMetrics(SM_CXVIRTUALSCREEN)-20)
        tk3=subprocess.Popen([sys.executable,'-c',f"import ctypes;ctypes.windll.shcore.SetProcessDpiAwareness(2)\nimport tkinter as t;r=t.Tk();r.title('LCTestWide');r.geometry('{w3}x260+10+10');r.attributes('-topmost',1)\nt.Label(r,text='Factura 48213',font=('Segoe UI',16),bg='white').pack(expand=1,fill='both');r.mainloop()"])
        try:
            tg3=wait(lambda:find_one(title='LCTestWide',pid=tk3.pid));time.sleep(.5)
            r3=W.RECT();u.GetWindowRect(tg3,C.byref(r3));R3=(r3.left+10-vx,r3.top+35-vy,r3.right-10-vx,r3.bottom-10-vy)
            conf('vis',save_dir=as_dir);capture(rect=R3)
            check('captura ancha responde',wait(lambda:'para más datos' in view() and idle()),view())
            antes=set(glob.glob(as_dir+'/*.png'))
            u.PostMessageW(chat(),WM_COMMAND,BN_CLICKED<<16|ID_SAVE,save_btns()['Guardar'])
            cid=convs()[-1].get('id','') if convs() else ''
            full_path=os.path.join(data,'history',cid+'-full.png')
            def _ancha_ok():
                nuevos=set(glob.glob(as_dir+'/*.png'))-antes
                return bool(nuevos) and any(complete_png_file(p,min_width=1568) is not None for p in nuevos) and complete_png_file(full_path,min_width=1568) is not None
            check('captura ancha: Guardar conserva el tamaño original y existe -full.png',bool(wait(_ancha_ok,t=8)),f'nuevos={sorted(set(glob.glob(as_dir+"/*.png"))-antes)} full={full_path}')
        finally:
            tk3.kill()
    else:
        print('captura ancha: pantalla virtual <1700 px, se omite')
    conf('txt');n=len(reqs);capture();check('fallback OCR',wait(lambda:len(reqs)==n+2 and 'para más datos' in view() and idle()),reqs[n:])
    o=reqs[-1]['messages'][1]['content'];check('OCR lee el texto','E0599' in o and '48213' in o,o);print('  OCR:',repr(o.split('<captura>')[1][:120]))
    # Declarado solo texto: se comprueba una vez (sonda sin streaming)
    # y, como la sonda da 500, el chat va solo con el texto OCR.
    conf('decl');n=len(reqs);capture();check('modelo declarado solo texto: comprueba y luego OCR',wait(lambda:'para más datos' in view() and idle()) and len(reqs)==n+2 and not reqs[n].get('stream',True) and isinstance(reqs[-1]['messages'][1]['content'],str),reqs[n:])
    # Declara solo texto pero ve de verdad: la sonda (sin streaming) da 200,
    # el chat envía imagen y el resultado queda guardado como sí.
    def falso_guardado():
        try:return read_cfg().get('vision_checked',{}).get(f"{read_cfg().get('endpoint','')}|falso") is True
        except Exception:return False
    conf('falso');n=len(reqs);capture();check('modelo declarado solo texto pero ve: comprueba y envía imagen',wait(lambda:'para más datos' in view() and idle()) and len(reqs)==n+2 and not reqs[n].get('stream',True) and isinstance(reqs[-1]['messages'][1]['content'],list),reqs[n:])
    check('modelo declarado solo texto pero ve: guarda vision_checked sí',bool(wait(falso_guardado,t=3)),read_cfg().get('vision_checked'))
    # search_providers como en las tarjetas de Ajustes: Firecrawl primero y
    # activado, Tavily y Camofox desactivados; solo sale la consulta.
    conf('vis',web_search=True,firecrawl_url=f'http://127.0.0.1:{srv.server_port}',search_providers=[{'id':'firecrawl','enabled':True},{'id':'tavily','enabled':False},{'id':'camofox','enabled':False}]);n=len(reqs);capture();check('búsqueda: ciclo completo',wait(lambda:len(search_reqs)>=1 and len(reqs)>=n+2 and 'París' in view() and idle()),f'reqs={reqs[n:]} search={search_reqs}')
    check('búsqueda: consulta sin imagen ni OCR',bool(search_reqs) and search_reqs[-1].get('query')=='capital de Francia' and set(search_reqs[-1])=={'query','limit','_auth'} and 'data:image' not in json.dumps(search_reqs[-1]) and 'E0599' not in json.dumps(search_reqs[-1]) and '<captura>' not in json.dumps(search_reqs[-1]),search_reqs[-1:] if search_reqs else '')
    check('búsqueda: resultado vuelve al modelo',len(reqs)>n+1 and any(m.get('role')=='tool' and 'ejemplo.test/paris' in str(m.get('content','')) for m in reqs[n+1].get('messages',[])),reqs[n+1:] if len(reqs)>n+1 else '')
    # (a) La respuesta tras buscar cita «[1]»: en la vista se ve el
    # número como superíndice, sin corchetes y sin la URL escrita. Solo
    # se mira el turno tras buscar: `view()` acumula toda la conversación
    # y turnos anteriores ya muestran «https://www.seat.es».
    def citation_state():
        # `view()` (WM_GETTEXT) devuelve el almacén con la instrucción
        # oculta HYPERLINK de RichEdit: se extrae solo esa instrucción y
        # se comprueba que apunte exactamente a la URL esperada; el resto
        # de comprobaciones se hacen sobre el texto sin ella.
        v=view();i=v.rfind('Respuesta tras buscar');raw=v[i:] if i>=0 else ''
        matches=re.findall(r'HYPERLINK\s+"([^"]+)"',raw)
        url=matches[0] if len(matches)==1 else None
        clean=re.sub(r'HYPERLINK\s+"[^"]+"','',raw,count=1) if len(matches)==1 else raw
        ok=bool(re.search(r'París\s*1',clean)) and url=='https://ejemplo.test/paris' and '[1]' not in clean and 'ejemplo.test' not in clean and 'https://' not in clean
        return ok,clean,url
    check('cita [1]: número visible sin corchetes ni URL',wait(lambda:citation_state()[0] and idle()) and citation_state()[0],f'url={citation_state()[2]!r} texto={citation_state()[1]!r}')
    if chat():shot(chat(),'cita.png')
    conf('vis',web_search=False);n2=len(reqs);capture();check('sin búsqueda no hay tools',wait(lambda:len(reqs)>n2 and idle()) and 'tools' not in reqs[-1] and 'buscar_web' not in reqs[-1]['messages'][0]['content'],reqs[-1:] if reqs else '')
    # (b) «[?]» sin buscar ni fuentes: se ve «Sin verificar».
    conf('unv',web_search=False);capture();check('[?] sin buscar muestra «Sin verificar»',wait(lambda:'Sin verificar' in view() and idle()) and '[?]' not in view(),view())
    # (c) Captura con texto inglés claro: aparece «Traducir»; al
    # pulsarlo, la petición sale sin tools y con el texto de
    # traducción, y el botón desaparece.
    tk2=subprocess.Popen([sys.executable,'-c',"import ctypes;ctypes.windll.shcore.SetProcessDpiAwareness(2)\nimport tkinter as t;r=t.Tk();r.title('LCTestEnglish');r.geometry('560x220+900+300');r.attributes('-topmost',1)\nt.Label(r,text='The price is not the same and you have to pay for it, because the delivery and the service are not included',font=('Segoe UI',16),bg='white',wraplength=520).pack(expand=1,fill='both');r.mainloop()"])
    try:
        tg2=wait(lambda:find_one(title='LCTestEnglish',pid=tk2.pid));time.sleep(.5)
        r2=W.RECT();u.GetWindowRect(tg2,C.byref(r2));R2=(r2.left+10-vx,r2.top+35-vy,r2.right-10-vx,r2.bottom-10-vy)
        conf('vis',web_search=False);capture(rect=R2)
        check('inglés: aparece el botón «Traducir»',wait(lambda:tr_visible() and idle()))
        n3=len(reqs);u.PostMessageW(chat(),WM_COMMAND,BN_CLICKED<<16|ID_TRANSLATE,tr_btn())
        check('«Traducir»: petición sin tools y con el texto de traducción',wait(lambda:len(reqs)>n3 and idle()) and 'tools' not in reqs[-1] and any('Tradúcelo al' in str(m.get('content','')) for m in reqs[-1].get('messages',[]) if m.get('role')=='user'),reqs[-1:] if reqs else '')
        check('«Traducir»: el botón desaparece',not tr_visible())
    finally:
        tk2.kill()
    # (d) Texto español: el botón no aparece.
    conf('vis');capture();check('español: no aparece «Traducir»',wait(lambda:idle() and not tr_visible()) and not tr_visible(),view())
    # (e) «Seleccionar texto»: la vista sustituye a la conversación sin
    # tocarla (borrador incluido); la petición a la IA va sin tools y
    # con SIN_TEXTO, y «Volver» restaura la conversación intacta.
    conf('vis');capture();check('texto: captura lista para seleccionar',wait(lambda:idle() and sel_text_btn() and u.IsWindowEnabled(sel_text_btn())))
    u.SendMessageW(inp(),WM_SETTEXT,0,C.create_unicode_buffer('borrador ficticio'))
    view_before=view();n=len(reqs)
    u.PostMessageW(chat(),WM_COMMAND,BN_CLICKED<<16|ID_SELECT_TEXT,sel_text_btn())
    check('texto: la vista sustituye a la conversación',wait(lambda:text_view_visible() and not u.IsWindowVisible(inp())))
    check('texto: petición de lectura sin tools y con SIN_TEXTO',wait(lambda:len(reqs)>n and 'tools' not in reqs[-1] and 'SIN_TEXTO' in json.dumps(reqs[-1])) and 'tools' not in reqs[-1] and 'SIN_TEXTO' in json.dumps(reqs[-1]),reqs[n:] if len(reqs)>n else 'sin petición')
    check('texto: la lectura de la IA aparece rotulada',wait(lambda:'Lectura de la IA' in text_view_text() and 'Seat Ibiza' in text_view_text()),text_view_text())
    check('texto: «SIN_TEXTO» no se ve nunca',wait(lambda:'Lectura de la IA' in text_view_text()) and 'SIN_TEXTO' not in text_view_text(),text_view_text())
    if CLIPBOARD:
        click_by_text(chat(),'Button','Copiar todo',ID_TEXT_COPY_ALL)
        check('texto: «Copiar todo» no sale de la vista',wait(lambda:text_view_visible()))
    else:
        # Sin --portapapeles no se pulsa: solo presencia, visibilidad y
        # activado, sin escribir en el portapapeles del usuario.
        copy_all_btn=next((c for c in children(chat(),'Button') if u.GetDlgCtrlID(c)==ID_TEXT_COPY_ALL),None)
        check('texto: «Copiar todo» presente, visible y activado (sin pulsar)',bool(copy_all_btn) and u.IsWindowVisible(copy_all_btn) and u.IsWindowEnabled(copy_all_btn),f'btn={copy_all_btn}')
    click_by_text(chat(),'Button','Volver',ID_TEXT_BACK)
    def volver_visible():
        i=inp()
        return bool(i) and u.IsWindowVisible(i)
    check('texto: «Volver» hace visible la caja',wait(volver_visible),f'caja={inp()!r}')
    def volver_textos():
        i=inp()
        return bool(i) and view()==view_before and txt(i)=='borrador ficticio'
    check('texto: «Volver» restaura conversación y borrador',wait(volver_textos),f'vista={view()!r} esperada={view_before!r} caja={(txt(inp()) if inp() else None)!r} esperada={"borrador ficticio"!r}')
    conf('vs');capture();check('respuesta con enlace de palabra clave',wait(lambda:'Visual Studio' in view() and idle()),view())
    # El destino del enlace «Visual Studio» no se lee aquí (callback
    # EDITSTREAM entre procesos); lo cubre el test de Rust citado arriba.
    set_selection(0,-1);check('selección muestra «Buscar en el navegador»',wait(lambda:(lambda h:bool(h) and u.IsWindowVisible(h))(sel_btn_hwnd())))
    conf('locked');capture();check('401 explica la API key',wait(lambda:'API key' in view() and idle()),view());check('la pregunta vuelve a la caja',txt(inp())!='');shot(chat(),'error.png')
    conf('slow');capture();check('streaming en curso',wait(lambda:len(view())>400) and not idle());u.PostMessageW(chat(),WM_COMMAND,ID_SEND,0);check('Parar',wait(idle));check('conexión cerrada',wait(lambda:reqs[-1]=='closed'));check('parcial guardado',len(convs()[-1]['messages'])==2)
    mem('con conversación')
    u.PostMessageW(chat(),WM_CLOSE,0,0);wait(lambda:not vis());time.sleep(3.1)
    # `chat()` ya solo devuelve visibles: la cerrada sin borrador debe
    # seguir en memoria oculta (no destruida hasta los 60 s).
    check('memoria oculta tras 3 s: la ventana cerrada sigue en memoria',bool(find_top('LocalCompanionChat')) and not any(u.IsWindowVisible(h) for h in find_top('LocalCompanionChat')))
    mem('oculta tras 3 s')
    u.PostMessageW(main,WM_APP_TRAY,0,0x205);time.sleep(.6)
    # Menú owner-draw sin cuentas ciegas: la ventana del menú (clase
    # #32768) responde a MN_GETHMENU y se enumeran sus ítems con
    # GetMenuItemInfoW; WM_MENUCHAR devuelve MNC_EXECUTE | posición.
    wins=wait(lambda:menu_windows() or None)
    mwin=wins[0] if wins else None
    check('menú de la bandeja abierto',bool(mwin))
    hmain=u.SendMessageW(mwin,MN_GETHMENU,0,0) if mwin else 0
    check('MN_GETHMENU devuelve el menú',bool(hmain),str(hmain))
    r=u.SendMessageW(main,WM_MENUCHAR,ord('h'),hmain) if hmain else 0
    check('WM_MENUCHAR H devuelve posición',bool(hmain) and r>>16==MNC_EXECUTE and r&0xffff>=0,hex(r))
    popup=next((i for i in range(u.GetMenuItemCount(hmain)) if (mi:=menu_info(hmain,i)) and mi.hSubMenu),None) if hmain else None
    check('submenú de historial localizado por MIIM_SUBMENU',popup is not None and popup==(r&0xffff),f'popup={popup} pos={r&0xffff}')
    mi0=menu_info(hmain,0) if hmain else None;mi1=menu_info(hmain,1) if hmain else None
    check('cabecera no seleccionable',bool(mi0 and mi0.fState & MFS_DISABLED and mi1 and not (mi1.fState & MFS_DISABLED)),f'mi0={mi0.fState if mi0 else None} mi1={mi1.fState if mi1 else None}')
    # Fila del submenú que garantiza «Seat»: la primera, de más reciente a
    # más antigua (orden de history::list), con captura y «Seat» en sus
    # mensajes. En el submenú las conversaciones van en posiciones 0..K-1.
    recent=sorted(convs(),key=lambda c:c.get('updated',0),reverse=True)
    target_pos=next((idx for idx,c in enumerate(recent) if os.path.exists(os.path.join(data,'history',str(c.get('id',''))+'.png')) and any('Seat' in str(m.get('text','')) for m in c.get('messages',[]))),None)
    check('historial: hay conversación con «Seat» y captura',target_pos is not None,f'conversaciones={[(c.get("id"),c.get("updated")) for c in recent]}')
    if popup is None or not hmain or not mwin:
        check('retomar desde historial',False,'sin submenú de historial localizado')
    elif target_pos is None:
        check('retomar desde historial',False,'sin fila con «Seat» en el historial')
    else:
        hsub=(menu_info(hmain,popup).hSubMenu if menu_info(hmain,popup) else 0)
        check('submenú: GetMenuItemInfoW devuelve hSubMenu',bool(hsub),str(hsub))
        if not hsub:
            check('retomar desde historial',False,'hSubMenu vacío')
        elif not press_and_highlight(mwin,hmain,popup,u.GetMenuItemCount(hmain)+2):
            check('navegación al submenú de historial por MFS_HILITE',False,f'hilite={highlighted_pos(hmain)} popup={popup}')
            check('retomar desde historial',False,'no se llegó al submenú de historial')
        else:
            check('navegación al submenú de historial por MFS_HILITE',True)
            u.PostMessageW(mwin,WM_KEYDOWN,VK_RIGHT,0);time.sleep(.4)
            sub_win=wait(lambda:next((w for w in menu_windows() if w!=mwin),None),t=3)
            check('submenú abierto',bool(sub_win),f'ventanas={menu_windows()}')
            if not sub_win:
                check('retomar desde historial',False,'ventana del submenú no encontrada')
            else:
                mit=menu_info(hsub,target_pos)
                es_conversacion=bool(mit and mit.wID==100+target_pos and not (mit.fState & MFS_DISABLED) and not (mit.fType & MFT_SEPARATOR))
                nav2=press_and_highlight(sub_win,hsub,target_pos,u.GetMenuItemCount(hsub)+2)
                check('submenú: resaltado es una conversación (no cabecera, separador ni «borrar»)',nav2 and es_conversacion,f'hilite={highlighted_pos(hsub)} objetivo={target_pos} wID={mit.wID if mit else None} fState={mit.fState if mit else None} fType={mit.fType if mit else None}')
                if nav2 and es_conversacion:
                    u.PostMessageW(sub_win,WM_KEYDOWN,VK_RETURN,0)
                    check('retomar desde historial',wait(vis) and 'Seat' in view(),view() if vis() else 'chat no visible')
                    conf('vis');n=len(reqs);ask('sigue');check('continuar retomada',wait(lambda:len(reqs)>n and idle()) and isinstance(reqs[n]['messages'][1]['content'],list))
    # Búsqueda en el historial: «Buscar en el historial…» (id 7, fila 3).
    u.PostMessageW(main,WM_APP_TRAY,0,0x205);time.sleep(.6)
    wins=wait(lambda:menu_windows() or None);mwin=wins[0] if wins else None
    check('búsqueda: menú de la bandeja abierto',bool(mwin))
    hmain_find=u.SendMessageW(mwin,MN_GETHMENU,0,0) if mwin else 0
    check('búsqueda: MN_GETHMENU devuelve el menú',bool(hmain_find),str(hmain_find))
    rb=u.SendMessageW(main,WM_MENUCHAR,ord('b'),hmain_find) if hmain_find else 0
    check('búsqueda: WM_MENUCHAR B devuelve la posición 3',bool(hmain_find) and rb>>16==MNC_EXECUTE and rb&0xffff==3,hex(rb))
    mi_find=menu_info(hmain_find,3) if hmain_find else None
    check('búsqueda: la fila 3 es el id 7',bool(mi_find and mi_find.wID==ID_FIND),f'wID={mi_find.wID if mi_find else None}')
    if mwin and hmain_find and press_and_highlight(mwin,hmain_find,3,u.GetMenuItemCount(hmain_find)+2):
        u.PostMessageW(mwin,WM_KEYDOWN,VK_RETURN,0)
    find_h=wait(lambda:find_one('LocalCompanionFind'))
    check('búsqueda: ventana LocalCompanionFind visible',bool(find_h) and u.IsWindowVisible(find_h),str(find_h))
    def find_edit():return next((c for c in children(find_h,'Edit') if c),None) if find_h else None
    def find_list():return next((c for c in children(find_h,'LISTBOX') if c),None) if find_h else None
    def find_status():return next((c for c in children(find_h,'STATIC') if c),None) if find_h else None
    def find_count():return u.SendMessageW(find_list(),LB_GETCOUNT,0,0) if find_list() else -1
    def set_find_query(t):
        e=find_edit()
        if e:u.SendMessageW(e,WM_SETTEXT,0,C.create_unicode_buffer(t))
    expected_find=len(glob.glob(data+'/history/*.json'))
    check('búsqueda: hay al menos dos conversaciones guardadas',expected_find>=2,str(expected_find))
    check('búsqueda: la lista tiene tantas filas como JSON en history',bool(find_h) and wait(lambda:find_count()==expected_find),f'filas={find_count()} esperadas={expected_find}')
    set_find_query('SEAT')
    check('búsqueda: palabra presente en mayúsculas deja resultados',bool(find_h) and wait(lambda:find_count()>=1),f'filas={find_count()}')
    set_find_query('palabranadie')
    def sin_resultados():
        st=find_status();return find_count()==0 and bool(st) and 'Ninguna conversación contiene «palabranadie»' in txt(st)
    check('búsqueda: texto inexistente deja cero y el estado lo dice',bool(find_h) and wait(sin_resultados),f'filas={find_count()} estado={(txt(find_status()) if find_status() else None)!r}')
    set_find_query('SEAT')
    check('búsqueda: tras buscar de nuevo hay resultados',bool(find_h) and wait(lambda:find_count()>=1),f'filas={find_count()}')
    close_visible_chats()
    e=find_edit()
    if e:u.PostMessageW(e,WM_KEYDOWN,VK_RETURN,0)
    check('búsqueda: Intro abre la conversación',bool(find_h) and wait(lambda: vis() and 'Seat' in view()),f'chat visible={vis()}')
    check('búsqueda: Intro deja la búsqueda abierta',bool(find_h) and u.IsWindow(find_h) and u.IsWindowVisible(find_h))
    u.PostMessageW(main,WM_APP_CAPTURE,0,0)
    check('búsqueda: WM_APP_CAPTURE oculta la búsqueda con el selector abierto',bool(find_h) and wait(ov) and not u.IsWindowVisible(find_h))
    if ov():u.PostMessageW(ov(),WM_KEYDOWN,VK_ESCAPE,0)
    check('búsqueda: Esc en el selector devuelve la búsqueda',bool(find_h) and wait(lambda:not ov()) and u.IsWindowVisible(find_h))
    e=find_edit()
    if e:u.PostMessageW(e,WM_KEYDOWN,VK_ESCAPE,0)
    check('búsqueda: Esc en la caja cierra la ventana',bool(find_h) and wait(lambda:not u.IsWindow(find_h)))
    subprocess.run([exe],env={**os.environ,'LOCALCOMPANION_DATA':data},timeout=5);ov_ok=bool(wait(ov));check('segunda instancia captura',ov_ok)
    if ov_ok:u.PostMessageW(ov(),WM_KEYDOWN,VK_ESCAPE,0)
    check('reaparece el chat al cancelar',ov_ok and wait(vis))
    check('sigue viva',app.poll() is None)
    # Idioma: cambiarlo en Ajustes sin reiniciar la app (el chat está
    # abierto): al guardar, `save()` publica WM_APP_CONFIG y el chat
    # abierto retexta sus botones en inglés.
    u.PostMessageW(main,WM_APP_TRAY,0,0x205);time.sleep(.6)
    wins=wait(lambda:menu_windows() or None);mwin=wins[0] if wins else None
    check('idioma: menú de la bandeja abierto para Ajustes',bool(mwin))
    hmain_lang=u.SendMessageW(mwin,MN_GETHMENU,0,0) if mwin else 0
    # Ajustes es la fila 6: 0 cabecera, 1 captura, 2 historial,
    # 3 «Buscar en el historial…», 4 «Consultas abiertas», 5 separador.
    nav_lang=press_and_highlight(mwin,hmain_lang,6,u.GetMenuItemCount(hmain_lang)+2) if mwin and hmain_lang else False
    check('idioma: navegación a Ajustes por MFS_HILITE',nav_lang)
    if nav_lang:u.PostMessageW(mwin,WM_KEYDOWN,VK_RETURN,0)
    st_lang=wait(lambda:find_one('LocalCompanionSettings'))
    check('idioma: Ajustes abierto sin reiniciar',bool(st_lang))
    if st_lang:
        time.sleep(.5)
        check('idioma: combo de idioma localizado',set_language(st_lang,'English'))
        click_by_text(st_lang,'Button','Guardar',1)
        check('idioma: Guardar cierra Ajustes',wait(lambda:not find_one('LocalCompanionSettings')))
        check('idioma: Guardar guarda ui_language=en',read_cfg().get('ui_language')=='en',str(read_cfg().get('ui_language')))
        check('idioma en: botones del chat en inglés sin reiniciar',wait(lambda:vis() and {'Send','Save','Save as…','Copy','New screenshot'}<=set(txt(b) for b in children(chat(),'Button'))),str([txt(b) for b in children(chat(),'Button')] if vis() else None))
    p=C.POINTER(C.c_char);u.PostMessageW(main,WM_DESTROY,0,0);check('sale limpia',wait(lambda:app.poll()==0))
    conf('');app=subprocess.Popen([exe],env={**os.environ,'LOCALCOMPANION_DATA':data});refresh_main();st=wait(lambda:find_one('LocalCompanionSettings'));check('sin modelo abre Ajustes',st);time.sleep(.8);shot(st,'settings.png')
    model=wait(lambda:model_combo(st))
    # El servidor simulado devuelve 5 modelos (vis, txt, decl, falso,
    # unv); se exige el recuento exacto, no solo «al menos 3». Si el
    # combo no llegó, el check falla con diagnóstico y no se usa.
    check('ajustes: lista de modelos cargada',bool(model) and bool(wait(lambda:u.SendMessageW(model,CB_GETCOUNT,0,0)==5)),'combo no localizado' if not model else f'count={u.SendMessageW(model,CB_GETCOUNT,0,0)}')
    # Orden del servidor simulado: vis (text+image), txt (sin declarar nada),
    # decl (solo text). vis -> Tiene visión; txt y decl -> Visión sin
    # confirmar (decl se comprobará en la primera captura).
    for name,exp in [('vis','Tiene visión'),('txt','Visión sin confirmar'),('decl','Visión sin confirmar')]:
        set_model(st,name)
        check(f'ajustes: visión declarada de {name}',wait(lambda exp=exp:card_title(st)==exp),card_title(st))
    check_btn=by_text(st,'Button','Comprobar')
    check('ajustes: botón Comprobar localizado',bool(check_btn))
    before=read_cfg();set_model(st,'vis')
    if check_btn:u.PostMessageW(st,WM_COMMAND,ID_CHECK,check_btn)
    check('ajustes: Comprobar vis = sí',wait(lambda:card_title(st)=='Tiene visión'),card_title(st))
    after=read_cfg();ep=after.get('endpoint','')
    check('ajustes: Comprobar solo guarda vision_checked',all(after.get(k)==v for k,v in before.items() if k!='vision_checked') and after.get('vision_checked',{}).get(f'{ep}|vis') is True,f'{before} -> {after}')
    set_model(st,'txt')
    if check_btn:u.PostMessageW(st,WM_COMMAND,ID_CHECK,check_btn)
    check('ajustes: Comprobar txt = no',wait(lambda:card_title(st)=='Sin visión'),card_title(st))
    check('ajustes: Comprobar txt guarda no',read_cfg().get('vision_checked',{}).get(f'{ep}|txt') is False,read_cfg().get('vision_checked'))
    before=read_cfg();model=wait(lambda:model_combo(st))
    if model:u.SendMessageW(model,WM_SETTEXT,0,C.create_unicode_buffer('locked'))
    else:check('ajustes: modelo locked tecleado',False,'combo de modelo no localizado')
    time.sleep(.1)
    if check_btn:u.PostMessageW(st,WM_COMMAND,ID_CHECK,check_btn)
    # El 401 se avisa en la nota (STATIC) y la tarjeta queda sin confirmar,
    # sin escribir vision_checked para locked.
    check('ajustes: Comprobar locked 401 no cambia estado',wait(lambda:any('API key' in txt(c) for c in children(st,'STATIC')) and card_title(st)=='Visión sin confirmar' and read_cfg().get('vision_checked',{}).get(f'{ep}|locked') is None),f"tarjeta={card_title(st)} cfg={read_cfg().get('vision_checked')}")
    check('ajustes: Comprobar locked no guarda otros campos',all(read_cfg().get(k)==v for k,v in before.items() if k!='vision_checked'),read_cfg())
    # Reordenar buscadores: Camofox (id de «Subir» 107 = 100 + 3*2 + 1)
    # sube una vez y se guarda; el orden debe quedar en el config.json.
    ok_nav=click_by_text(st,'Button','Búsqueda web',32)
    up_btn=wait(lambda:next((c for c in children(st,'Button') if u.GetDlgCtrlID(c)==107 and u.IsWindowVisible(c)),None))
    check('ajustes: botón Subir de Camofox localizado y visible',bool(ok_nav and up_btn),f'nav={ok_nav} btn={up_btn}')
    if up_btn:u.PostMessageW(st,WM_COMMAND,107,up_btn)
    time.sleep(.3)
    click_by_text(st,'Button','Guardar',1)
    check('ajustes: Guardar cierra Ajustes tras reordenar',wait(lambda:not find_one('LocalCompanionSettings')))
    check('ajustes: reordenar guarda search_providers',[p['id'] for p in read_cfg().get('search_providers',[])]==['tavily','camofox','firecrawl'],str(read_cfg().get('search_providers')))
    saved_provs=read_cfg().get('search_providers',[])
    app.kill();wait(lambda:app.poll() is not None)
    conf('',search_providers=saved_provs);app=subprocess.Popen([exe],env={**os.environ,'LOCALCOMPANION_DATA':data});refresh_main()
    st=wait(lambda:find_one('LocalCompanionSettings'));check('sin modelo reabre Ajustes tras reordenar',st);time.sleep(.5)
    click_by_text(st,'Button','Búsqueda web',32);time.sleep(.3)
    def top_of(h):
        r=W.RECT();u.GetWindowRect(h,C.byref(r));return r.top
    heads=[]
    for c in children(st,'STATIC'):
        if not u.IsWindowVisible(c):continue
        partes=txt(c).split('. ',1)
        if len(partes)==2 and partes[0].isdigit() and partes[1] in('Tavily','Firecrawl','Camofox'):heads.append(c)
    heads.sort(key=top_of)
    check('ajustes: orden de buscadores conservado al reabrir',[txt(h) for h in heads]==['1. Tavily','2. Camofox','3. Firecrawl'],str([txt(h) for h in heads]))
    # Registro de diagnóstico: interruptor en Captura, apagado por
    # defecto; al activar y guardar, el config lo refleja.
    ok_nav=click_by_text(st,'Button','Captura y chat',31)
    diag_btn=wait(lambda:next((c for c in children(st,'Button') if u.GetDlgCtrlID(c)==ID_DIAG_ON and u.IsWindowVisible(c)),None))
    check('diagnóstico: interruptor localizado y visible en «Captura y chat»',bool(ok_nav and diag_btn),f'nav={ok_nav} btn={diag_btn}')
    if diag_btn:u.PostMessageW(st,WM_COMMAND,BN_CLICKED<<16|ID_DIAG_ON,diag_btn)
    click_by_text(st,'Button','Guardar',1)
    check('diagnóstico: Guardar cierra Ajustes',wait(lambda:not find_one('LocalCompanionSettings')))
    check('diagnóstico: Guardar guarda diagnostics_log',read_cfg().get('diagnostics_log') is True,read_cfg())
    app.kill();wait(lambda:app.poll() is not None)
    conf('vis',diagnostics_log=True);app=subprocess.Popen([exe],env={**os.environ,'LOCALCOMPANION_DATA':data});refresh_main()
    capture();check('diagnóstico: respuesta con registro activo',wait(lambda:idle()))
    diag_path=os.path.join(data,'diagnostico.log')
    def diag_last():
        try:
            lines=[l for l in open(diag_path,encoding='utf-8').read().splitlines() if l.strip()]
            return json.loads(lines[-1]) if lines else None
        except Exception:return None
    check('diagnóstico: diagnostico.log con una línea JSON',wait(lambda:bool(diag_last())),diag_path)
    rec=diag_last() or {}
    check('diagnóstico: línea con kind/end/http_status y sin contenido',rec.get('kind')=='answer' and rec.get('end')=='done' and rec.get('http_status')==200 and 'Seat Ibiza' not in open(diag_path,encoding='utf-8').read() and '/v1' not in rec.get('origin',''),str(rec))
    # Parar en la vista de texto: la captura va con 'vis' y se espera
    # a la respuesta terminada; 'slow' se escribe después, porque la
    # vista de texto relee la configuración al abrirse
    # (src/chat/textview.rs:109), así que la lectura usa 'slow'.
    conf('vis');capture()
    check('texto Parar: captura lista',wait(lambda:idle() and sel_text_btn() and u.IsWindowEnabled(sel_text_btn())),view())
    conf('slow')
    n=len(reqs);u.PostMessageW(chat(),WM_COMMAND,BN_CLICKED<<16|ID_SELECT_TEXT,sel_text_btn())
    check('texto Parar: lectura lenta en curso',wait(lambda:len(reqs)>n and reqs[-1].get('model')=='slow' and 'SIN_TEXTO' in json.dumps(reqs[-1]) and 'Seat Ibiza' in text_view_text()),f'reqs={reqs[n:] if len(reqs)>n else "sin petición"} texto={text_view_text()!r}')
    stop_btn=wait(lambda:next((c for c in children(chat(),'Button') if u.GetDlgCtrlID(c)==ID_TEXT_STOP and u.IsWindowVisible(c)),None))
    check('texto Parar: botón Parar visible en lectura',bool(stop_btn),f'botones={[(u.GetDlgCtrlID(c),txt(c)) for c in children(chat(),"Button")]}' if chat() else 'sin chat')
    if stop_btn:
        n2=len(reqs)
        u.PostMessageW(chat(),WM_COMMAND,BN_CLICKED<<16|ID_TEXT_STOP,stop_btn)
        check('texto Parar: marca «Respuesta detenida»',wait(lambda:'Respuesta detenida' in text_view_text()),text_view_text())
        check('texto Parar: conexión cerrada',wait(lambda:'closed' in reqs[n2:]),f'reqs[n2:]={reqs[n2:]!r} (n2={n2})')
        check('texto Parar: lo leído sigue visible',wait(lambda:'Seat Ibiza' in text_view_text()),text_view_text())
    # Con diagnostics_log ausente (defecto), un turno no añade líneas.
    before=diag_last()
    conf('vis');capture();check('diagnóstico apagado: turno sin registro',wait(lambda:idle()) and diag_last()==before)
    # --- Varias consultas (encargo 3d, punto C) ---
    def chats_visible():return [h for h in find_top('LocalCompanionChat') if u.IsWindowVisible(h)]
    def view_h(h):
        r=children(h,'RICHEDIT50W');return txt(r[0]) if r else ''
    def inp_h(h):return u.FindWindowExW(h,None,'Edit',None)
    def idle_h(h):
        # Por ID (ID_SEND), no por el primer hijo: el orden de
        # enumeración no se confunde con el de creación.
        b=next((c for c in children(h,'Button') if u.GetDlgCtrlID(c)==ID_SEND),None)
        return bool(b) and txt(b)=='Enviar'
    def rect_h(h):
        r=W.RECT();u.GetWindowRect(h,C.byref(r));return (r.left,r.top,r.right,r.bottom)
    def ask_h(h,t):
        # VK_RETURN lo atiende `input_proc` de la caja, no la ventana:
        # hay que enviarlo a `inp_h(h)`, como hace `ask`.
        i=inp_h(h)
        if not i:return False
        u.SendMessageW(i,WM_SETTEXT,0,C.create_unicode_buffer(t));u.PostMessageW(i,WM_KEYDOWN,VK_RETURN,0);return True
    def stop_h(h):
        b=next((c for c in children(h,'Button') if u.GetDlgCtrlID(c)==ID_SEND),None)
        if not b:return False
        u.PostMessageW(h,WM_COMMAND,BN_CLICKED<<16|ID_SEND,b);return True
    first=chat();view_first=view_h(first)
    conf('vis');n=len(reqs);capture(rect=R,close_prev=False)
    second=wait(lambda:next((h for h in chats_visible() if h!=first),None))
    check('varias: segunda captura abre otra ventana',bool(second),str(chats_visible()))
    primera_intacta=wait(lambda:bool(first) and u.IsWindowVisible(first) and view_h(first)==view_first,t=3)
    check('varias: la primera queda intacta',primera_intacta,f"visible={bool(first) and bool(u.IsWindowVisible(first))} texto igual={bool(first) and view_h(first)==view_first} texto={view_h(first) if first else 'sin primera'}")
    check('varias: la segunda responde',bool(second) and wait(lambda:'para más datos' in view_h(second) and idle_h(second)) and len(reqs)>n,view_h(second) if second else 'sin segunda')
    # Ocultado para capturar y restauración al cancelar: con el
    # selector abierto ninguna ventana de consulta es visible (no
    # salen en la imagen); al pulsar Esc vuelven en su sitio.
    rects_before={h:rect_h(h) for h in chats_visible()}
    u.PostMessageW(main,WM_APP_CAPTURE,0,0);ov_open=wait(ov)
    check('varias: las ventanas se ocultan para capturar',bool(ov_open) and not any(u.IsWindowVisible(h) for h in find_top('LocalCompanionChat')),str(find_top('LocalCompanionChat')))
    if ov_open:u.PostMessageW(ov(),WM_KEYDOWN,VK_ESCAPE,0)
    # `wait(lambda:not ov())` solo no basta: el selector se destruye
    # antes de que `WM_APP_SHOT` restaure las ventanas. Se exige en el
    # mismo predicado visibilidad y rectángulo de todas.
    check('varias: al cancelar vuelven visibles y en su sitio',wait(lambda:not ov() and len(rects_before)==len(chats_visible()) and all(u.IsWindowVisible(h) and rect_h(h)==r for h,r in rects_before.items())),str({h:rect_h(h) for h in rects_before}))
    # «Parar» una no afecta a otra: con 'slow' ambas están
    # respondiendo; se para solo la segunda.
    conf('slow');len_antes={first:len(view_h(first)),second:len(view_h(second))}
    ok_ask=ask_h(second,'pregunta de la segunda') and ask_h(first,'pregunta de la primera')
    # La vista acumula turnos anteriores: se exige crecimiento desde
    # antes de cada pregunta, no un total absoluto.
    check('varias: ambas responden a la vez',ok_ask and wait(lambda:len(view_h(second))>len_antes[second]+400 and len(view_h(first))>len_antes[first]+400 and not idle_h(second) and not idle_h(first)))
    stop_h(second)
    check('varias: Parar detiene solo la segunda',wait(lambda:idle_h(second)) and not idle_h(first),f'segunda idle={idle_h(second)} primera idle={idle_h(first)}')
    stop_h(first);check('varias: Parar también detiene la primera',wait(lambda:idle_h(first)))
    # Límite de 20: se abren capturas hasta 20 visibles; la vigesimoprimera
    # se rechaza sin abrir ventana nueva ni tocar las existentes.
    while len(chats_visible())<20:
        antes=len(chats_visible())
        conf('vis');capture(rect=R,close_prev=False)
        if not wait(lambda:len(chats_visible())>antes,t=8):break
    check('varias: límite de 20 consultas abiertas',len(chats_visible())==20,str(len(chats_visible())))
    # La vigesimoprimera no pasa por `capture()`: con 20 abiertas `main`
    # rechaza antes de abrir el selector, así que `capture()` esperaría
    # 8 s a un overlay que no viene. Se envía `WM_APP_CAPTURE` directo y
    # se exige que no aparezca overlay ni ventana nueva.
    hwnds_before=set(chats_visible());conf('vis');u.PostMessageW(main,WM_APP_CAPTURE,0,0);time.sleep(1.0)
    check('varias: la vigesimoprimera captura se rechaza',not ov() and set(chats_visible())==hwnds_before,str(chats_visible()))
    # «Cerrar todas» desde el submenú «Consultas abiertas» del menú
    # de la bandeja: ninguna visible y el historial intacto.
    n_convs=len(convs())
    u.PostMessageW(main,WM_APP_TRAY,0,0x205);time.sleep(.6)
    wins=wait(lambda:menu_windows() or None);mwin=wins[0] if wins else None
    hmain=u.SendMessageW(mwin,MN_GETHMENU,0,0) if mwin else 0
    ok_close=False;paso='menú abierto';diag='';sub_win=None;hsub=0;pos=None;hilite=None
    if not (mwin and hmain):
        diag=f'paso=menú abierto: mwin={mwin} hmain={hmain} ventanas de menú={menu_windows()}'
    else:
        paso='fila «Consultas abiertas»'
        if not press_and_highlight(mwin,hmain,4,u.GetMenuItemCount(hmain)+2):
            diag=f'paso=fila «Consultas abiertas»: hilite={highlighted_pos(hmain)} objetivo=4 ventanas de menú={menu_windows()}'
        else:
            paso='submenú abierto'
            u.PostMessageW(mwin,WM_KEYDOWN,VK_RIGHT,0);time.sleep(.4)
            sub_win=wait(lambda:next((w for w in menu_windows() if w!=mwin),None),t=3)
            if not sub_win:
                diag=f'paso=submenú abierto: sin ventana de submenú ventanas de menú={menu_windows()}'
            else:
                paso='posición'
                hsub=u.SendMessageW(sub_win,MN_GETHMENU,0,0)
                pos=next((i for i in range(u.GetMenuItemCount(hsub)) if (mi:=menu_info(hsub,i)) and mi.wID==ID_CLOSE_ALL),None) if hsub else None
                if pos is None:
                    diag=f'paso=posición: fila ID_CLOSE_ALL no localizada hsub={hsub} ventanas de menú={menu_windows()}'
                else:
                    paso='fila resaltada'
                    # CloseAll es la última fila: con VK_UP desde la
                    # primera se llega dando la vuelta, sin bajar una a
                    # una por las 22 filas de 20 consultas.
                    if not press_and_highlight(sub_win,hsub,pos,2,tecla=VK_UP):
                        hilite=highlighted_pos(hsub)
                        diag=f'paso=fila resaltada: hilite={hilite} objetivo={pos} ventanas de menú={menu_windows()}'
                    else:
                        hilite=highlighted_pos(hsub)
                        mit=menu_info(hsub,hilite) if hilite is not None else None
                        if hilite!=pos or not mit or mit.wID!=ID_CLOSE_ALL:
                            diag=f'paso=fila resaltada: hilite={hilite} objetivo={pos} wID={mit.wID if mit else None} esperado={ID_CLOSE_ALL} ventanas de menú={menu_windows()}'
                        else:
                            u.PostMessageW(sub_win,WM_KEYDOWN,VK_RETURN,0);ok_close=True
    cierre_ok=bool(ok_close and wait(lambda:not chats_visible()) and len(convs())==n_convs)
    if not cierre_ok:
        if not diag:
            diag=f'paso={paso}: ok={ok_close} visibles={chats_visible()} convs={len(convs())}/{n_convs} ventanas de menú={menu_windows()}'
        # Limpieza sin ocultar el fallo: el check de abajo sigue
        # fallando, pero el menú y las consultas no arrastran el
        # fallo a las comprobaciones siguientes.
        for _w in menu_windows():u.PostMessageW(_w,WM_KEYDOWN,VK_ESCAPE,0)
        time.sleep(.2)
        for _w in menu_windows():u.PostMessageW(_w,WM_KEYDOWN,VK_ESCAPE,0)
        close_visible_chats()
    check('varias: «Cerrar todas» cierra todas y conserva el historial',cierre_ok,diag or f'ok={ok_close} visibles={chats_visible()} convs={len(convs())}/{n_convs}')
    # Clic izquierdo en la bandeja sin consultas abiertas: captura.
    u.PostMessageW(main,WM_APP_TRAY,0,WM_LBUTTONUP)
    check('varias: clic en la bandeja sin consultas captura',wait(ov))
    if ov():u.PostMessageW(ov(),WM_KEYDOWN,VK_ESCAPE,0)
    check('varias: al cancelar sin consultas no aparece ninguna',wait(lambda:not ov()) and not chats_visible())
    # Clic izquierdo en la bandeja con una consulta abierta: abre el
    # selector (no solo trae la consulta al frente); al seleccionar
    # aparece una segunda ventana y la primera sigue intacta.
    conf('vis');capture()
    first_tray=chat()
    check('bandeja: primera consulta abierta',bool(first_tray) and wait(lambda:idle_h(first_tray)),str(first_tray))
    view_tray=view_h(first_tray) if first_tray else ''
    u.PostMessageW(main,WM_APP_TRAY,0,WM_LBUTTONUP)
    tray_ov=wait(ov)
    check('bandeja: clic con consulta abierta abre el selector',bool(tray_ov))
    if tray_ov:
        u.PostMessageW(tray_ov,WM_LBUTTONDOWN,1,L(R[0],R[1]));u.PostMessageW(tray_ov,WM_MOUSEMOVE,1,L(R[2],R[3]));u.PostMessageW(tray_ov,WM_LBUTTONUP,0,L(R[2],R[3]))
        second_tray=wait(lambda:next((h for h in chats_visible() if h!=first_tray),None))
        check('bandeja: la selección abre una segunda ventana',bool(second_tray),str(chats_visible()))
        primera_tray_intacta=wait(lambda:bool(first_tray) and u.IsWindowVisible(first_tray) and view_h(first_tray)==view_tray,t=3)
        check('bandeja: la primera sigue intacta',primera_tray_intacta,f"visible={bool(first_tray) and bool(u.IsWindowVisible(first_tray))} texto igual={bool(first_tray) and view_h(first_tray)==view_tray} texto={view_h(first_tray) if first_tray else 'sin primera'}")
    # Doble clic en la bandeja: dos `WM_LBUTTONUP` seguidos dejan un
    # solo selector (el segundo no duplica ni oculta sin restaurar).
    u.PostMessageW(main,WM_APP_TRAY,0,WM_LBUTTONUP);u.PostMessageW(main,WM_APP_TRAY,0,WM_LBUTTONUP)
    check('bandeja: doble clic deja un solo selector',wait(ov) and len(find_top('LocalCompanionOverlay'))==1,str(find_top('LocalCompanionOverlay')))
    if ov():u.PostMessageW(ov(),WM_KEYDOWN,VK_ESCAPE,0)
    check('bandeja: al cancelar el doble clic vuelven las consultas',wait(lambda:not ov() and bool(first_tray) and u.IsWindowVisible(first_tray)))
    close_visible_chats()
    check('bandeja: limpieza tras los clics de bandeja',not chats_visible())
    check('varias: la app sigue viva tras cerrar todas',app.poll() is None)
finally:
    # También se llega aquí si capture() detecta la sesión bloqueada a
    # mitad de la prueba: ningún proceso de prueba debe quedar vivo.
    for _p in(globals().get('app'),globals().get('tk'),globals().get('tk2'),globals().get('tk3')):
        if _p is not None:
            try:_p.kill()
            except Exception:pass
    shutil.rmtree(data,ignore_errors=True)
print('TODO OK' if ok else 'HAY FALLOS')
sys.exit(0 if ok else 1)
