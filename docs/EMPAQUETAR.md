# Empaquetar LocalContext

Cómo generar el instalador de Windows, el ZIP portable y los hashes de
comprobación. El comando no ejecuta el instalador ni abre la app.

## Requisitos

- `rustup` con el target `x86_64-pc-windows-gnu`.
- Inno Setup 6.7.3 o posterior (`ISCC.exe`), por ejemplo con
  `winget install -e --id JRSoftware.InnoSetup`. El script lo busca en el
  `PATH`, en `%LOCALAPPDATA%\Programs\Inno Setup 6` y en
  `Program Files (x86)\Inno Setup 6`.
- Windows PowerShell 5.1 o PowerShell 7.

## Comando

```powershell
pwsh -ExecutionPolicy Bypass -File tools\empaquetar.ps1
```

En Windows PowerShell 5.1, `powershell -ExecutionPolicy Bypass -File
tools\empaquetar.ps1`.

## Qué genera

El script compila en release solo con `--target-dir target\paquete` (nunca
toca `target\release`), con `--locked` y con `--remap-path-prefix` para la
carpeta de Cargo, la de rustup y la del repositorio, calculadas al ejecutar.
Comprueba que el `.exe` no contiene la ruta del perfil del usuario y, si
aparece, se detiene sin generar nada.

Antes de generar, el script borra de `target\paquete\salida\` solo los
artefactos anteriores de este mismo script: `LocalContext-Setup-*.exe`,
`LocalContext-*-portable.zip` y `SHA256SUMS.txt`. Así, al subir la versión
no queda un instalador antiguo que haga fallar el paso que espera un único
instalador.

En `target\paquete\salida\` deja:

- `LocalContext-Setup-<versión>.exe`: instalador de Inno Setup, solo para el
  usuario, x64, Windows 10 o posterior. Inglés, español y gallego según el
  idioma del sistema, sin preguntar si coincide con el suyo. Deja un único
  acceso directo en el Menú Inicio (`{autoprograms}\LocalContext`), sin
  carpeta de programa ni acceso al desinstalador. Instala en `{app}`
  `localcontext.exe`, `LICENSE` y `THIRD-PARTY-NOTICES.txt` (sección
  `[Files]` del `.iss`); la desinstalación los elimina, como los demás
  archivos de esa sección. No hay página de aceptación de licencia.
- `LocalContext-<versión>-portable.zip`: solo `localcontext.exe`, `LICENSE` y
  `THIRD-PARTY-NOTICES.txt`, en la raíz del ZIP.
- `SHA256SUMS.txt`: hashes SHA-256 de los dos archivos anteriores.

La versión sale del propio `.exe` (`VS_VERSIONINFO`), nunca se escribe a mano
en el script de Inno Setup, y se muestra siempre con tres partes: `0.1.0` en
el nombre del instalador, `AppVersion`, `UninstallDisplayName` y el ZIP
(aunque el `.exe` guarde cuatro partes, `0.1.0.0`).

## Cómo subir la versión

1. Cambia `version` en `Cargo.toml` y actualiza `Cargo.lock` con
   `cargo update -p localcontext` o con una compilación normal.
2. Ejecuta de nuevo `tools\empaquetar.ps1`. Los nombres de archivo llevan la
   nueva versión (la del `exe`, con tres partes visibles: `0.1.0`).
3. No toques el `AppId` de `installer\localcontext.iss`: es fijo y
   identifica la instalación; cambiarlo rompería las actualizaciones.

## Avisos de terceros

`THIRD-PARTY-NOTICES.txt` (raíz) recoge los avisos de licencia de las
dependencias que quedan en el binario de Windows, la biblioteca estándar
de Rust y el runtime de MinGW-w64. El script `tools\empaquetar.ps1`
comprueba que existe, igual que `LICENSE`, y lo copia al ZIP; el
instalador lo incluye en `{app}`. Al cambiar dependencias hay que
regenerarlo:

1. Lista con `cargo tree --target x86_64-pc-windows-gnu -e normal` y
   excluye los proc-macros y lo demás que solo se usa al compilar.
2. Con `cargo metadata` localiza el `manifest_path` de cada crate en la
   caché de Cargo y copia el texto real de su archivo de licencia, eligiendo
   MIT cuando hay opción; agrupa los textos idénticos.
3. Para Rust y MinGW-w64 usa los archivos locales del toolchain
   (`share/doc/rust/licenses/…`, `share/doc/COPYING3`,
   `share/doc/COPYING.RUNTIME`), sin inventar titulares.
4. Mantén la mención a `installer/Galician.isl` con la autoría de su
   cabecera, sin copiar correos.

## Prueba en Windows Sandbox

`tools\probar-instalador.ps1` lanza los siete casos automatizados
(instalación nueva, arranque, actualización con la app abierta, app que
no responde, desinstalaciones silenciosas e interactiva) dentro de
Windows Sandbox, con la red desactivada y `target\paquete\salida` y
`tools` en solo lectura; solo `target\paquete\prueba\resultados` se
escribe. Espera hasta 10 minutos a `resultados\fin.txt`. Deja
`resultados\resumen.txt` con cada PASA/FALLA y los registros de Inno, y
`resultados\fin.txt` con `OK` o `FALLO`; `OK` solo si no hubo una
excepción general, existe `resumen.txt` y se ejecutaron los 7 casos sin
fallos. Exige `WindowsSandbox.exe` (función activada y equipo reiniciado)
y no ejecuta nada en el PC real: el script interior se niega a correr si
el usuario no es `WDAGUtilityAccount`. Para solo generar el `.wsb` sin
abrirlo, usa `pwsh -ExecutionPolicy Bypass -File tools\probar-instalador.ps1 -SoloGenerar`.

Si existe `wsb.exe`, el `.wsb` no lleva `LogonCommand`: el script abre
el Sandbox, obtiene su id con `wsb list --raw` y lanza el script
interior desde fuera con `wsb exec --id <id> -r ExistingLogin -c
"<orden>"`, reintentando hasta 90 s solo mientras no exista
`resultados\resumen.txt` para no lanzarlo dos veces. Si ya hay un
Sandbox abierto al empezar, se detiene sin tocarlo: no es el suyo. Al
terminar, cierra con `wsb stop --id` solo el Sandbox que abrió, salvo
con `-MantenerAbierto`. Sin `wsb.exe` usa `LogonCommand` como antes y
no cierra el Sandbox a la fuerza. Tras cada desinstalación espera
hasta 60 s a que no quede ningún `unins*.exe` ni la carpeta
`Programs\LocalContext` y a que no siga vivo ningún proceso del
desinstalador; la ruta del desinstalador se obtiene de `UninstallString`.

## Pruebas manuales

No hay cobertura automatizada de la instalación: comprueba a mano, en una
máquina de pruebas y no en la de trabajo:

1. Instalar desde cero y abrir LocalContext desde el menú Inicio.
2. Marcar «Iniciar con Windows» en una instalación nueva y comprobar el
   valor `LocalContext` en
   `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
3. Actualizar con la app abierta: el instalador debe cerrarla y seguir, la
   casilla «Iniciar con Windows» no debe aparecer y no debe tocar el valor
   de inicio con Windows que elijas dentro de la app.
4. Desinstalar conservando los datos: tras cerrar la app y confirmar la
   desinstalación, la pregunta de borrar datos sale con «No» por defecto y
   la carpeta de datos (`%LOCALAPPDATA%\LocalContext`) debe seguir intacta.
5. Desinstalar borrando los datos: la carpeta de datos desaparece, pero las
   capturas de `Imágenes\LocalContext` no se tocan.
6. Desinstalar en silencio: nunca pregunta ni borra los datos del usuario.
7. Con una instancia de pruebas (`LocalContext-test`) abierta, instalar o
   actualizar no debe cerrarla: el cierre busca clase y título, no solo la
   clase.

## Aviso de SmartScreen

El instalador y la app no están firmados digitalmente. Windows puede
mostrar el aviso de SmartScreen al ejecutar el instalador por primera vez:
«Windows ha protegido tu PC». Pulsa «Más información» y «Ejecutar de todas
formas». No se trata de un problema del paquete, solo de la falta de firma.
