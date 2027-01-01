; LocalContext - instalador de Inno Setup 6, solo para el usuario y x64.
; La versión se lee del propio .exe (VS_VERSIONINFO), nunca se duplica aquí.
#ifndef MyAppExe
  #define MyAppExe "..\target\paquete\release\localcontext.exe"
#endif
#ifndef OutputDir
  #define OutputDir "..\target\paquete\salida"
#endif
#define MyAppName "LocalContext"
#define MyAppPublisher "onann"
; Versión visible con tres partes (p. ej. 0.1.0), derivada siempre del
; .exe: GetVersionComponents la descompone en Major/Minor/Rev/Build y se
; descartan el cuarto componente y los ceros de relleno.
#define MyAppMajor
#define MyAppMinor
#define MyAppRev
#define MyAppBuild
#define MyAppVersionComponents GetVersionComponents(MyAppExe, MyAppMajor, MyAppMinor, MyAppRev, MyAppBuild)
#define MyAppVersion Str(MyAppMajor) + "." + Str(MyAppMinor) + "." + Str(MyAppRev)
; AppId fijo: NO cambiar nunca. Identifica la instalación y las actualizaciones.
; La doble llave inicial es el escape del preprocesador: queda {GUID} al compilar.
#define MyAppId "{{313FCDAA-D307-4767-A053-B5D528EE9E0B}"

[Setup]
AppId={#MyAppId}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={autopf}\LocalContext
PrivilegesRequired=lowest
DisableProgramGroupPage=yes
ShowLanguageDialog=auto
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
SetupIconFile=..\assets\icon.ico
UninstallDisplayIcon={app}\localcontext.exe
UninstallDisplayName={#MyAppName} {#MyAppVersion}
OutputDir={#OutputDir}
OutputBaseFilename=LocalContext-Setup-{#MyAppVersion}
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "galician"; MessagesFile: "Galician.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "startup"; Description: "{cm:StartWithWindows,{#MyAppName}}"; Flags: unchecked; Check: ShouldShowStartupTask

[Files]
Source: "{#MyAppExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\THIRD-PARTY-NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\LocalContext"; Filename: "{app}\localcontext.exe"; IconFilename: "{app}\localcontext.exe"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\localcontext.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\localcontext.exe"; Description: "{cm:LaunchProgram,{#MyAppName}}"; Flags: postinstall nowait skipifsilent

[CustomMessages]
english.StartWithWindows=Start %1 with Windows
spanish.StartWithWindows=Iniciar %1 con Windows
galician.StartWithWindows=Iniciar %1 con Windows
english.CloseAppFailed=LocalContext is still running and could not be closed. Please close it manually and try again.
spanish.CloseAppFailed=LocalContext sigue en marcha y no se ha podido cerrar. Ciérrelo manualmente y vuelva a intentarlo.
galician.CloseAppFailed=LocalContext segue en marcha e non se puido pechar. Pécheo manualmente e inténteo de novo.
english.DeleteUserData=Delete LocalContext user data?%n%nThis will delete the history and settings stored in the LocalContext data folder. Saved captures in Pictures\LocalContext will not be deleted.%n%nChoose No to keep the history and settings.
spanish.DeleteUserData=¿Borrar los datos de usuario de LocalContext?%n%nSe borrarían el historial y los ajustes guardados en la carpeta de datos de LocalContext. Las capturas guardadas en Imágenes\LocalContext no se borrarán.%n%nElija «No» para conservar el historial y los ajustes.
galician.DeleteUserData=Borrar os datos de usuario de LocalContext?%n%nBorraríanse o historial e os axustes gardados na carpeta de datos de LocalContext. As capturas gardadas en Imaxes\LocalContext non se borrarán.%n%nEscolla «Non» para conservar o historial e os axustes.

[Code]
const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  AppMutexName = 'LocalContext';
  AppWindowClass = 'LocalContextMain';
  AppWindowTitle = 'LocalContext';
  WM_CLOSE = $0010;
  CloseTimeoutMs = 15000;
  ClosePollMs = 250;

var
  gIsUpgrade: Boolean;

{ Busca por clase Y título: la clase sola también la tiene una instancia
  de pruebas (LocalContext-test), que no debe cerrarse. }
function FindWindowW(lpClassName, lpWindowName: String): HWND;
external 'FindWindowW@user32.dll stdcall';

{ Cierra la app en marcha sin forzarla: manda WM_CLOSE a la ventana principal
  (clase LocalContextMain y título LocalContext) y espera con límite a que
  desaparezca el mutex LocalContext. Devuelve False si sigue en marcha al
  agotarse el plazo. }
function CloseLocalContext: Boolean;
var
  Hwnd: HWND;
  Elapsed: LongInt;
begin
  if not CheckForMutexes(AppMutexName) then begin
    Result := True;
    Exit;
  end;
  Hwnd := FindWindowW(AppWindowClass, AppWindowTitle);
  if Hwnd <> 0 then
    { PostMessage, no SendMessage: este no bloquearía si la app no
      responde y el límite de CloseTimeoutMs no llegaría a aplicarse. }
    PostMessage(Hwnd, WM_CLOSE, 0, 0);
  Elapsed := 0;
  while CheckForMutexes(AppMutexName) and (Elapsed < CloseTimeoutMs) do begin
    Sleep(ClosePollMs);
    Elapsed := Elapsed + ClosePollMs;
  end;
  Result := not CheckForMutexes(AppMutexName);
end;

{ Una instalación previa en la carpeta de la app (exe o desinstalador)
  marca una actualización. }
function IsPreviousInstall: Boolean;
begin
  Result := FileExists(ExpandConstant('{app}\localcontext.exe')) or
    FileExists(ExpandConstant('{app}\unins000.exe'));
end;

{ Al actualizar, la casilla «Iniciar con Windows» se oculta: se ignora y
  manda lo elegido dentro de la app. Se comprueba aquí, en la página de
  tareas, con la misma detección que PrepareToInstall y ssPostInstall
  (vía gIsUpgrade): no puede usar gIsUpgrade, que aún no se ha fijado. }
function ShouldShowStartupTask: Boolean;
begin
  Result := not IsPreviousInstall;
end;

function NormalizeSeparators(const S: String): String;
var
  T: String;
begin
  T := S;
  StringChange(T, '/', '\');
  Result := T;
end;

{ El valor Run apunta a esta instalación solo si, sin comillas, coincide con
  el exe de la carpeta de la app. Puede apuntar a otra copia: en ese caso
  no se toca. }
function RunValuePointsToApp: Boolean;
var
  Value: String;
begin
  Result := False;
  if not RegQueryStringValue(HKCU, RunKey, 'LocalContext', Value) then
    Exit;
  Result := SameText(NormalizeSeparators(RemoveQuotes(Trim(Value))),
    NormalizeSeparators(ExpandConstant('{app}\localcontext.exe')));
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  NeedsRestart := False;
  gIsUpgrade := IsPreviousInstall;
  if not CloseLocalContext then
    Result := CustomMessage('CloseAppFailed')
  else
    Result := '';
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then begin
    { Al actualizar no se toca el valor Run: manda lo que el usuario haya
      elegido después dentro de la app. En instalación nueva solo se escribe
      si se marcó la casilla, con el mismo formato que set_run_value. }
    if not gIsUpgrade and WizardIsTaskSelected('startup') then
      RegWriteStringValue(HKCU, RunKey, 'LocalContext',
        '"' + ExpandConstant('{app}\localcontext.exe') + '"');
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  DeleteUserData: Boolean;
begin
  if CurUninstallStep = usUninstall then begin
    if not CloseLocalContext then begin
      { En modo silencioso se cancela sin mostrar el aviso. }
      if not UninstallSilent then
        MsgBox(CustomMessage('CloseAppFailed'), mbError, MB_OK);
      Abort;
    end;
    if RunValuePointsToApp then
      RegDeleteValue(HKCU, RunKey, 'LocalContext');
    { La pregunta va tras cerrar la app y antes de borrar, ya que el
      usuario ha confirmado que quiere desinstalar. «No» por defecto y,
      en modo silencioso, ni se pregunta ni se borra. }
    DeleteUserData := False;
    if not UninstallSilent then
      DeleteUserData := MsgBox(CustomMessage('DeleteUserData'),
        mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES;
    { Solo la carpeta de datos de usuario. Nunca Imágenes\LocalContext. }
    if DeleteUserData then
      DelTree(ExpandConstant('{localappdata}\LocalContext'), True, True, True);
  end;
end;
