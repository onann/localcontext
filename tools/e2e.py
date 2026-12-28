"""Prueba de interfaz de LocalCompanion contra un servidor OpenAI falso local.

Arranca la app con LOCALCOMPANION_DATA apuntando a target\\e2e\\data, abre una
ventana de prueba y verifica captura, respuesta con vision, OCR, historial,
ajustes y cierre limpio. Las capturas PNG quedan en target\\e2e y se
conservan: solo se borra target\\e2e\\data, al empezar y al terminar.

Uso: python tools\\e2e.py target\\release\\localcompanion.exe

Aviso: abre ventanas y toma el foco durante menos de un minuto.
"""

import ctypes as C,ctypes.wintypes as W,json,os,sys,time,threading,subprocess,struct,zlib,shutil,base64,glob
from http.server import BaseHTTPRequestHandler,ThreadingHTTPServer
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
here=os.path.dirname(os.path.abspath(__file__));exe=sys.argv[1];out=os.path.join(os.path.dirname(here),'target','e2e');data=os.path.join(out,'data');os.makedirs(out,exist_ok=True);shutil.rmtree(data,ignore_errors=True);os.makedirs(data)
def grab(h):
    # Captura en memoria con PrintWindow (BGRA, arriba-abajo); no toca disco.
    r=W.RECT();u.GetWindowRect(h,C.byref(r));w,hh=r.right-r.left,r.bottom-r.top;s=u.GetDC(None);d=g.CreateCompatibleDC(s);b=g.CreateCompatibleBitmap(s,w,hh);g.SelectObject(d,b);u.PrintWindow(h,d,2)
    bi=struct.pack('<IiiHHIIiiII',40,w,-hh,1,32,0,0,0,0,0,0)+b'\0'*16;buf=C.create_string_buffer(w*hh*4);g.GetDIBits(d,b,0,hh,buf,bi,0);return w,hh,buf.raw
def px(img,x,y):
    w,h,p=img;i=(y*w+x)*4;return p[i:i+4]
def shot(h,name):
    w,hh,p=grab(h)
    rgb=bytearray(w*hh*3);rgb[0::3]=p[2::4];rgb[1::3]=p[1::4];rgb[2::3]=p[0::4]
    c=lambda t,x:struct.pack('>I',len(x))+t+x+struct.pack('>I',zlib.crc32(t+x))
    open(os.path.join(out,name),'wb').write(b'\x89PNG\r\n\x1a\n'+c(b'IHDR',struct.pack('>IIBBBBB',w,hh,8,2,0,0,0))+c(b'IDAT',zlib.compress(b''.join(b'\0'+bytes(rgb[i*w*3:(i+1)*w*3]) for i in range(hh))))+c(b'IEND',b''))
def check_fullscreen():
    st=C.c_int();C.WinDLL('shell32').SHQueryUserNotificationState(C.byref(st));print('estado usuario',st.value)
    if st.value in(2,3,4):sys.exit('pantalla completa: no molesto')
check_fullscreen()
reqs=[];search_reqs=[];ANS="## Seat Ibiza (2021)\nEs un **Seat Ibiza** de quinta generación, acabado `FR`.\n\n- Motor probable: **1.0 TSI** de 110 CV\n- Precio de segunda mano: 14.000–17.000 €\n\n1. Mira la matrícula\n2. Consulta https://www.seat.es para más datos 🚗\n";SEARCH_ANS="Respuesta tras buscar: la capital de Francia es París.\n"
class Hd(BaseHTTPRequestHandler):
    protocol_version='HTTP/1.1'
    def log_message(s,*a):pass
    def js(s,c,o):
        b=json.dumps(o).encode();s.send_response(c);s.send_header('Content-Length',str(len(b)));s.end_headers();s.wfile.write(b)
    def do_GET(s):s.js(200,{"data":[{"id":"vis","architecture":{"input_modalities":["text","image"]}},{"id":"txt"},{"id":"decl","architecture":{"input_modalities":["text"]}}]})
    def do_POST(s):
        b=json.loads(s.rfile.read(int(s.headers['Content-Length'])));b['_auth']=s.headers.get('Authorization')
        if s.path.rstrip('/').endswith('/v2/search'):
            search_reqs.append(b);return s.js(200,{"success":True,"data":{"web":[{"title":"Capital de Francia","url":"https://ejemplo.test/paris","description":"La capital de Francia es París."}]}})
        reqs.append(b)
        m=b.get('model','');img=isinstance(b['messages'][1]['content'],list)
        if m=='locked':return s.js(401,{"error":{"message":"Invalid API Key"}})
        if not b.get('stream',True):
            # probe_vision (llm.rs): sin streaming, con imagen. Solo vis la ve.
            if m=='vis':return s.js(200,{"choices":[{"message":{"content":"rojo y azul"}}]})
            return s.js(500,{"error":{"message":"image input is not supported - hint: you may need to provide the mmproj"}})
        if m not in('vis','slow') and img:return s.js(500,{"error":{"message":"image input is not supported - hint: you may need to provide the mmproj"}})
        if b.get('tools') and not any(m2.get('role')=='tool' for m2 in b['messages']):
            s.send_response(200);s.send_header('Transfer-Encoding','chunked');s.end_headers()
            def w(x):s.wfile.write(b'%x\r\n'%len(x)+x+b'\r\n');s.wfile.flush()
            try:
                w(('data: '+json.dumps({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"buscar_web","arguments":'{"consulta": "capital de Francia"}'}}]}}]})+'\n\n').encode())
                w(b'data: [DONE]\n\n');s.wfile.write(b'0\r\n\r\n')
            except OSError:reqs.append('closed')
            return
        text=SEARCH_ANS if b.get('tools') else ANS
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
    json.dump({"endpoint":f"http://127.0.0.1:{srv.server_port}/v1","model":m,"hotkey":"",**x},open(os.path.join(data,'config.json'),'w'))
ok=True
def check(n,c,extra=''):
    global ok;ok&=bool(c);print('OK  ' if c else 'FAIL',n,extra if not c else '',flush=True)
def wait(f,t=8):
    e=time.time()+t
    while time.time()<e:
        r=f()
        if r:return r
        time.sleep(.03)
tk=subprocess.Popen([sys.executable,'-c',"import ctypes;ctypes.windll.shcore.SetProcessDpiAwareness(2)\nimport tkinter as t;r=t.Tk();r.title('LCTestTarget');r.geometry('520x220+300+300');r.attributes('-topmost',1)\nt.Label(r,text='Error E0599: metodo no encontrado\\nFactura 48213  Total 129,95',font=('Segoe UI',16),bg='white').pack(expand=1,fill='both');r.mainloop()"])
conf('vis');t0=time.time();app=subprocess.Popen([exe],env={**os.environ,'LOCALCOMPANION_DATA':data})
main=wait(lambda:u.FindWindowW('LocalCompanionMain','LocalCompanion-test'));print('arranque ms',round((time.time()-t0)*1000))
tg=wait(lambda:u.FindWindowW(None,'LCTestTarget'));time.sleep(.5)
vx,vy=u.GetSystemMetrics(76),u.GetSystemMetrics(77);r=W.RECT();u.GetWindowRect(tg,C.byref(r));R=(r.left+10-vx,r.top+35-vy,r.right-10-vx,r.bottom-10-vy)
class MC(C.Structure):_fields_=[('cb',C.c_uint),('f',C.c_uint)]+[(f'x{i}',C.c_size_t) for i in range(8)]+[('priv',C.c_size_t)]
def mem(tag):
    m=MC();m.cb=C.sizeof(m);C.WinDLL('psapi').GetProcessMemoryInfo(C.c_void_p(int(app._handle)),C.byref(m),m.cb);print(f'memoria {tag}: WS {m.x1/1048576:.1f} MB, privada {m.priv/1048576:.1f} MB, pico privada {m.x7/1048576:.1f} MB (PeakPagefileUsage)')
mem('reposo')
ov=lambda:u.FindWindowW('LocalCompanionOverlay',None);chat=lambda:u.FindWindowW('LocalCompanionChat',None);vis=lambda:chat() and u.IsWindowVisible(chat())
L=lambda x,y:(y&0xffff)<<16|(x&0xffff)
def capture(cancel=False,drag=False):
    check_fullscreen()
    t=time.time();u.PostMessageW(main,0x8002,0,0);o=wait(ov);ms=round((time.time()-t)*1000)
    if cancel:u.PostMessageW(o,0x100,27,0);return wait(lambda:not ov())
    if drag:
        mem('selector abierto')
        u.UpdateWindow(o);before=grab(o)
        pts=[(R[0],R[1]),(R[0]+30,R[1]+20),(R[2]-25,R[3]-20),(R[0]-25,R[1]-15),(R[2],R[3])]
        u.PostMessageW(o,0x201,1,L(*pts[0]));time.sleep(.08)
        for p in pts[1:]:u.PostMessageW(o,0x200,1,L(*p));time.sleep(.08)
        time.sleep(.25);u.UpdateWindow(o);after=grab(o)
        far=(max(0,R[0]-30),max(0,R[1]-30));inside=((R[0]+R[2])//2,(R[1]+R[3])//2)
        check('selector: lejos de la selección no cambia',px(before,*far)[:3]==px(after,*far)[:3],f'{px(before,*far)} vs {px(after,*far)}')
        fb,fa=px(before,*inside),px(after,*inside)
        check('selector: dentro sin oscurecer',sum(fa[:3])>=sum(fb[:3]) and (sum(fa[:3])>sum(fb[:3]) or fb[:3]==b'\x00\x00\x00'),f'{fb} vs {fa}')
    else:
        u.PostMessageW(o,0x201,1,L(R[0],R[1]));u.PostMessageW(o,0x200,1,L(R[2],R[3]))
    u.PostMessageW(o,0x202,0,L(R[2],R[3]));wait(lambda:not ov());wait(vis);return ms
def txt(h):
    n=u.SendMessageW(h,14,0,None);b=C.create_unicode_buffer(n+1);u.SendMessageW(h,13,n+1,b);return b.value
view=lambda:txt(u.FindWindowExW(chat(),None,'RICHEDIT50W',None));inp=lambda:u.FindWindowExW(chat(),None,'Edit',None)
def button(i):
    h=None
    for _ in range(i+1):h=u.FindWindowExW(chat(),h,'Button',None)
    return h
idle=lambda:txt(button(0))=='Enviar'
def ask(t):u.SendMessageW(inp(),12,0,C.create_unicode_buffer(t));u.PostMessageW(inp(),0x100,13,0)
def children(h,cls):
    out=[];prev=None
    while True:
        nxt=u.FindWindowExW(h,prev,cls,None)
        if not nxt:return out
        out.append(nxt);prev=nxt
def by_text(h,cls,text):return next((c for c in children(h,cls) if txt(c)==text),None)
def set_model(st,idx):
    model=children(st,'COMBOBOX')[0];u.SendMessageW(model,0x146,idx,0);time.sleep(.05)
    u.PostMessageW(st,0x111,(1<<16),model) # WM_COMMAND / CBN_SELCHANGE (settings.rs)
def vision_line(st):
    return next((c for c in children(st,'STATIC') if txt(c).startswith('Visión:')),None)
def read_cfg():return json.load(open(os.path.join(data,'config.json'),encoding='utf8'))
convs=lambda:[json.load(open(f,encoding='utf8')) for f in sorted(glob.glob(data+'/history/*.json'))]
try:
    check('Esc cancela',capture(True) and not vis())
    print('captura->overlay ms',capture(drag=True))
    check('respuesta con visión',wait(lambda:'para más datos' in view() and idle()),view());check('envía imagen',isinstance(reqs[-1]['messages'][1]['content'],list))
    check('markdown aplicado','**' not in view() and '##' not in view(),view());check('sin clave no hay cabecera',reqs[-1]['_auth'] is None)
    ask('¿Y cuánto consume?');check('segunda pregunta',wait(lambda:len(reqs)==2 and view().count('para más datos')==2 and idle()),view())
    check('contexto completo',[m['role'] for m in reqs[-1]['messages']]==['system','user','assistant','user'])
    time.sleep(.3);shot(chat(),'chat.png');c=convs();check('historial guardado',len(c)==1 and len(c[0]['messages'])==4);check('PNG guardado',len(glob.glob(data+'/history/*.png'))==1)
    conf('txt');n=len(reqs);capture();check('fallback OCR',wait(lambda:len(reqs)==n+2 and 'para más datos' in view() and idle()),reqs[n:])
    o=reqs[-1]['messages'][1]['content'];check('OCR lee el texto','E0599' in o and '48213' in o,o);print('  OCR:',repr(o.split('<captura>')[1][:120]))
    conf('decl');n=len(reqs);capture();check('modelo declarado solo texto: 1 petición sin imagen',wait(lambda:'para más datos' in view() and idle()) and len(reqs)==n+1)
    conf('vis',web_search=True,firecrawl_url=f'http://127.0.0.1:{srv.server_port}');n=len(reqs);capture();check('búsqueda: ciclo completo',wait(lambda:len(search_reqs)>=1 and len(reqs)>=n+2 and 'París' in view() and idle()),f'reqs={reqs[n:]} search={search_reqs}')
    check('búsqueda: consulta sin imagen ni OCR',bool(search_reqs) and search_reqs[-1].get('query')=='capital de Francia' and set(search_reqs[-1])=={'query','limit','_auth'} and 'data:image' not in json.dumps(search_reqs[-1]) and 'E0599' not in json.dumps(search_reqs[-1]) and '<captura>' not in json.dumps(search_reqs[-1]),search_reqs[-1:] if search_reqs else '')
    check('búsqueda: resultado vuelve al modelo',len(reqs)>n+1 and any(m.get('role')=='tool' and 'ejemplo.test/paris' in str(m.get('content','')) for m in reqs[n+1].get('messages',[])),reqs[n+1:] if len(reqs)>n+1 else '')
    conf('vis',web_search=False);n2=len(reqs);capture();check('sin búsqueda no hay tools',wait(lambda:len(reqs)>n2 and idle()) and 'tools' not in reqs[-1] and 'buscar_web' not in reqs[-1]['messages'][0]['content'],reqs[-1:] if reqs else '')
    conf('locked');capture();check('401 explica la API key',wait(lambda:'API key' in view() and idle()),view());check('la pregunta vuelve a la caja',txt(inp())!='');shot(chat(),'error.png')
    conf('slow');capture();check('streaming en curso',wait(lambda:len(view())>400) and not idle());u.PostMessageW(chat(),0x111,10,0);check('Parar',wait(idle));check('conexión cerrada',wait(lambda:reqs[-1]=='closed'));check('parcial guardado',len(convs()[-1]['messages'])==2)
    mem('con conversación')
    u.PostMessageW(chat(),0x10,0,0);wait(lambda:not vis());time.sleep(3.1);mem('oculta tras 3 s')
    u.PostMessageW(main,0x8001,0,0x205);time.sleep(.6)
    for key in(0x28,0x28,0x27,0x28,0x0D):u.PostMessageW(main,0x100,key,0);time.sleep(.2)
    check('retomar desde historial',wait(vis) and 'Seat' in view());conf('vis');n=len(reqs);ask('sigue');check('continuar retomada',wait(lambda:len(reqs)>n and idle()) and isinstance(reqs[n]['messages'][1]['content'],list))
    subprocess.run([exe],env={**os.environ,'LOCALCOMPANION_DATA':data},timeout=5);check('segunda instancia captura',wait(ov));u.PostMessageW(ov(),0x100,27,0);check('reaparece el chat al cancelar',wait(vis))
    check('sigue viva',app.poll() is None)
    p=C.POINTER(C.c_char);u.PostMessageW(main,2,0,0);check('sale limpia',wait(lambda:app.poll()==0))
    conf('');app=subprocess.Popen([exe],env={**os.environ,'LOCALCOMPANION_DATA':data});st=wait(lambda:u.FindWindowW('LocalCompanionSettings',None));check('sin modelo abre Ajustes',st);time.sleep(.8);shot(st,'settings.png')
    model=children(st,'COMBOBOX')[0]
    check('ajustes: lista de modelos cargada',wait(lambda:u.SendMessageW(model,0x143,0,0)>=3))
    for idx,(exp,extra) in enumerate([('sí, se enviará','declarado'),('no, se usará','declarado'),('sin confirmar',None)]):
        set_model(st,idx);time.sleep(.05);line=txt(vision_line(st));check(f'ajustes: visión declarada de {["vis","txt","decl"][idx]}',exp in line and (extra is None or extra in line),line)
    check_btn=by_text(st,'Button','Comprobar');before=read_cfg();set_model(st,0);u.PostMessageW(st,0x111,21,check_btn)
    check('ajustes: Comprobar vis = sí',wait(lambda:txt(vision_line(st)).endswith('(comprobado)') and 'sí' in txt(vision_line(st))),txt(vision_line(st)))
    after=read_cfg();ep=after.get('endpoint','')
    check('ajustes: Comprobar solo guarda vision_checked',all(after.get(k)==v for k,v in before.items() if k!='vision_checked') and after.get('vision_checked',{}).get(f'{ep}|vis') is True,f'{before} -> {after}')
    set_model(st,1);u.PostMessageW(st,0x111,21,check_btn)
    check('ajustes: Comprobar txt = no',wait(lambda:txt(vision_line(st)).endswith('(comprobado)') and 'no, se usará' in txt(vision_line(st))),txt(vision_line(st)))
    check('ajustes: Comprobar txt guarda no',read_cfg().get('vision_checked',{}).get(f'{ep}|txt') is False,read_cfg().get('vision_checked'))
    before=read_cfg();set_model(st,2);u.SendMessageW(model,0xC,0,C.create_unicode_buffer('locked'));time.sleep(.1);u.PostMessageW(st,0x111,21,check_btn)
    note=children(st,'STATIC')[-1]
    check('ajustes: Comprobar locked 401 no cambia estado',wait(lambda:'API key' in txt(note)) and 'sin confirmar' in txt(vision_line(st)) and read_cfg().get('vision_checked',{}).get(f'{ep}|locked') is None,f"nota={txt(note)} línea={txt(vision_line(st))} cfg={read_cfg().get('vision_checked')}")
    check('ajustes: Comprobar locked no guarda otros campos',all(read_cfg().get(k)==v for k,v in before.items() if k!='vision_checked'),read_cfg())
finally:
    app.kill();tk.kill();shutil.rmtree(data,ignore_errors=True)
print('TODO OK' if ok else 'HAY FALLOS')
