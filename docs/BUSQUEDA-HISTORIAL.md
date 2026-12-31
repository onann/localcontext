# Buscar en el historial

Definición de la búsqueda en las conversaciones guardadas. Sirve para
encontrar una conversación de los últimos 7 días a partir de una palabra
que se recuerda y volver a abrirla.

## Qué hace

- Se abre desde el submenú «Historial» del menú de la bandeja, en
  «Buscar en el historial…», justo encima de «Borrar historial…».
  Tiene letra de acceso como el resto.
- Usa una ventana propia y única. Si ya está abierta, vuelve al frente.
- Busca mientras se escribe, en todas las conversaciones guardadas y no
  solo en las 25 del submenú. Con la caja vacía las enseña todas.
- Mira en las respuestas de la IA, en el texto de la imagen (OCR) y en
  las preguntas escritas por el usuario. La pregunta automática no
  cuenta: es la misma en todas y saldría siempre.
- El título no se guarda aparte: sale de la primera respuesta, así que
  buscar en las respuestas ya lo cubre.
- No importan mayúsculas ni tildes, y `ñ` equivale a `n`. Con varias
  palabras tienen que estar todas, en cualquier orden y en cualquier
  parte de la conversación. Vale un trozo: «factur» encuentra «facturas».
- El orden es el del historial: primero la más reciente.

## Qué enseña

Cada resultado tiene dos líneas:

1. Título y fecha.
2. De dónde sale la coincidencia («Respuesta», «Texto de la imagen» o
   «Tu pregunta») y el fragmento que la rodea. Se elige el texto con más
   palabras de la búsqueda; a igualdad, en ese mismo orden.

Las palabras encontradas se resaltan en las dos líneas. Una línea de
estado bajo la caja dice cuántas hay y cubre los casos vacíos: cargando,
historial vacío y ninguna coincidencia.

## Teclado

| Tecla | Acción |
| --- | --- |
| Arriba, Abajo, Re Pág, Av Pág | Mueven la selección sin salir de la caja |
| Intro (o doble clic) | Abre la conversación elegida |
| Tab | Pasa de la caja a la lista y al revés |
| Escribir con la lista activa | Sigue en la caja |
| Esc | Cierra la búsqueda |

Al abrir un resultado la búsqueda se queda detrás, para poder mirar el
siguiente. Si la conversación ya está abierta, su ventana pasa al frente.
Con 20 consultas abiertas, la línea de estado lo avisa.

## Texto de la imagen

El OCR en segundo plano solo quedaba en memoria: llegaba al disco si
después terminaba una respuesta. Si terminaba más tarde, se perdía y la
búsqueda habría fallado sin avisar.

- Al llegar el OCR, si la conversación ya está en disco se le añade el
  texto sin cambiar su fecha: ni cambia de orden ni dura más días. Si no
  está en disco, lo guarda la respuesta al terminar, como antes. Nunca se
  crea un archivo, así que no resucita una conversación borrada.
- No se hace ningún OCR nuevo para buscar.
- Las conversaciones antiguas sin texto se buscan por sus respuestas y
  preguntas. La línea de estado dice cuántas no tienen texto de imagen.
  Al reabrir una con un modelo con visión, la app ya repetía el OCR;
  ahora ese texto se guarda. El resto caduca a los 7 días.
- «Seleccionar texto» sigue sin guardar nada en disco, como promete su
  documentación.

## Recursos y privacidad

- Sin índice ni archivos nuevos. Al abrir la ventana, un hilo lee los
  JSON del historial y los deja preparados en memoria; se vuelve a leer
  al volver a la ventana. Al cerrarla se libera todo.
- La búsqueda es local. El texto buscado no se guarda ni se escribe en
  las trazas ni en el registro de diagnóstico.
- La ventana se oculta al capturar, como las demás, y se cierra al
  borrar el historial.
- La lista es virtual (no copia texto por fila) para que cada pulsación
  sea instantánea también con cientos de conversaciones; a cambio, los
  lectores de pantalla no leen cada fila.
