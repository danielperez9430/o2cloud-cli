# Migrar

- [De la 1.x a la 2.0](#migrar-de-la-1x-a-la-20): la salida JSON (esquema 2), opciones que se mantenían para scripts antiguos, quitadas.
- [De la 0.x a la 1.0](#migrar-de-la-0x-a-la-10): códigos de salida, errores con `--json`, la ventana de acceso, archivos que ya están en la nube.

> Read in English: [MIGRATING.md](MIGRATING.md)

# Migrar de la 1.x a la 2.0

La 2.0 cambia poco para quien la usa en una terminal: comandos, opciones, mensajes y códigos de salida siguen igual (solo `-j` pasa a 4 por defecto), y también la sesión y los archivos que subiste (la caché se rehace una vez, sola). Cambia la salida JSON, para programas: una sola forma para todos los comandos (el esquema 2), escrita a medida que avanza. Si un script o una app lee `--json` o `--json-lines`, lee esta página. El formato completo está en [docs/SCHEMA.md](docs/SCHEMA.md). La 1.x sigue recibiendo arreglos en la rama `1.x`.

## Resumen

| Tema | 1.x | 2.0 | Qué hacer |
|---|---|---|---|
| [Forma](#una-forma-para-todos-los-comandos) | Un valor por comando: un objeto, una lista, o un objeto para un archivo | Siempre `{"schema":2,"command","run","items":[…],"summary":{…},"error"?}` | Leer `items` y `summary` |
| [Qué comandos](#todos-los-comandos-los-dos-formatos) | `--json` en casi todos; `--json-lines` solo en transferencias | Los dos en todos (`--format json\|jsonl`) | Nada; `--json` y `--json-lines` siguen funcionando |
| [IDs](#ids-rutas-y-acciones) | `id`, o `parts` para un archivo en partes, más `ids` | Solo `ids`, siempre una lista | Usar `ids` (`ids[0]` para un archivo entero) |
| [Rutas](#ids-rutas-y-acciones) | `path` era a veces local (`download`, `download-dir`, `fix`) | `path` es siempre en la nube; `local`, en este ordenador (absoluta), y `rel`, dentro del directorio | Leer `local` para dónde está un archivo aquí |
| [Acciones](#ids-rutas-y-acciones) | `differs`, `older`, `empty`, `unchanged` y `upload`/`update`/`resume`/`delete` en simulaciones | `skipped` con `reason`; una simulación usa las palabras de la ejecución real | Traducir las acciones antiguas (tabla abajo) |
| [Errores](#errores) | Un texto por archivo fallido; el error de la ejecución en lugar de su resultado | Un objeto por archivo fallido (`code`, `message`, `retryable`, `status`, `sapi_code`); el error de la ejecución después de sus elementos | Leer `error.message`; mirar `error` en el objeto |
| [Eventos](#eventos) | `start`, `file`, `summary`, `error`, eventos del zip | `start`, `item`, `end` (siempre el último), `phase`; `retry` con una sola forma | Renombrar los eventos que lees |
| [Cancelar](#cancelar) | Ctrl-C cortaba sin salida; responder que no salía con `0` o `2` | `cancelled`, código `130`, y la salida se cierra | Tratar `130` como cancelado |
| [Archivos a la vez](#archivos-a-la-vez) | `-j 2` en `upload-dir` y `download-dir`; `upload` de uno en uno | `-j 4`, y `upload` tiene `-j` | Los items de `upload` llegan según acaba cada archivo: emparéjalos por `local` |
| [Dónde está la sesión](#dónde-está-la-sesión) | Toda en `auth.json` | Los secretos en el llavero del sistema, el resto en `auth.json` (se mueve sola) | Para copiar una sesión a otra máquina, inicia sesión con `O2CLOUD_KEYCHAIN=0`; tareas sin escritorio, igual |
| [Quitado](#quitado) | `--skip-existing`, `fix-jpeg`, `ls -s uploaded`, `login --phone` | Ya no existen (código `2`) | Usar `--on-conflict skip`, `fix`, `-s added` |
| [Salida bonita](#una-forma-para-todos-los-comandos) | `--json` iba sangrado | Compacto | Pásalo por `jq` |

## Una forma para todos los comandos

La 1.x escribía lo que tenía cada comando: `ls --json` un objeto con `folders` y `files`, `ls -a --json` una lista, `upload --json` un objeto para un archivo y una lista para varios, y solo el error cuando fallaba un único archivo. La 2.0 escribe un objeto compacto para todos los comandos, con las claves en este orden:

```json
{"schema":2,"command":"ls","run":"3fa9c1d2","items":[…],"summary":{"path":"/Fotos","folders":1,"files":2,"bytes":40,"total":2}}
```

- `items`: lo listado o hecho, uno por archivo, carpeta, enlace, etiqueta… (en `ls`, primero las carpetas y después los archivos).
- `summary`: recuentos y totales; lo que la 1.x tenía al lado de la lista (`path` en `ls`, `trash_size` en `trash`…) está aquí. `quota` y `capabilities` solo tienen resumen; el `softdeleted` de `quota` es `trash`.
- `error`: solo si falla, al final.
- `dry_run`: en los comandos con `--dry-run`.

Los elementos se escriben según llegan: `ls -a --json` con 300.000 archivos tarda 0,4 s y usa 124 MB, donde la 1.9 tardaba 0,7 s y usaba 458 MB. Una ejecución que se cancela o falla por un error interno cierra igualmente el objeto, con su error; para seguir una ejecución larga según avanza, lee `--format jsonl`, cuyas líneas se escriben una a una.

```sh
# 1.x                                  # 2.0
o2cloud ls --json | jq '.files[].id'   o2cloud ls --json | jq '.items[] | select(.kind=="file") | .ids[0]'
o2cloud ls -a --json | jq '.[].path'   o2cloud ls -a --json | jq '.items[].path'
o2cloud quota --json | jq .used        o2cloud quota --json | jq .summary.used
```

## Todos los comandos, los dos formatos

`--format json` (alias `--json`) y `--format jsonl` (alias `--json-lines`) funcionan con todos los comandos, también `rm`, `mv`, `login` y `status`, donde la 1.x rechazaba `--json-lines` fuera de las transferencias. `--json` es ahora una opción global: puede ir en cualquier parte de la línea. `o2cloud capabilities --json` dice el esquema y los comandos del binario que tienes.

## IDs, rutas y acciones

| 1.x | 2.0 |
|---|---|
| `id`, `parts` | `ids` (siempre una lista; varios para un archivo en partes) |
| `source`, `source_parts` (`cp`) | `source_ids` |
| `folder_id` (`trash restore`) | `folderid` |
| `folder: true` (`share`, entradas de `--delete`) | `kind: "folder"` (`target_kind` en `share`) |
| `kind` de una etiqueta | `label_kind` (`kind` es `label`) |
| `mediatype` (`trash`) | `type` |
| `deleted_ms`, `expires_ms` (`trash`) | quitados: `deleted`, `expires` (ISO 8601) |
| ruta `cloud` (`download-dir`, entradas de `--delete`) | `path` |
| objeto `cloud` de un conflicto | `existing` (`ids`, `size`, `modified`) |
| `path` donde se guardó un archivo (`download`, `download-dir`), `path` de `fix` | `local` (absoluta) |
| `local` relativa al directorio (`upload-dir`, `download-dir`) | `rel`; `local` es absoluta |
| `foldername` (`shares`) | `name` |
| `skipped: true/false` | quitado: lo dice `action` |
| `replaces` (simulación) | `replaced` |
| listas `files` y `folders` (`ls`, `find`), listas `restored`/`deleted`/`not_deleted` (`trash`) | `items`, con `kind` y `action` |

| `action` de la 1.x | `action` de la 2.0 |
|---|---|
| `differs` | `skipped`, `reason: "differs"` |
| `older` | `skipped`, `reason: "older"` |
| `empty` (o `empty: true`) | `skipped`, `reason: "empty"` |
| `skipped` (ya estaba) | `skipped`, `reason: "same"` |
| simulación `upload`, `update`, `resume` | `uploaded`, `updated`, `resumed` |
| simulación `unchanged` | `skipped`, `reason: "same"` |
| simulación `download`, `resume` | `downloaded`, `resumed` |
| simulación `delete` de `--delete` | `deleted` |
| `deleted` de `trash rm` | `purged` |
| `created: true/false` de `mkdir` | `created` / `exists`, un elemento por carpeta de la ruta |

Una simulación se dice una vez, en `dry_run: true` arriba, ya no en cada entrada.

## Errores

El error de la ejecución mantiene sus campos (`code`, `message`, `retryable`, `exit_code`, `run`) y añade `status` (el estado HTTP que respondió O2 Cloud) y `sapi_code` (su código, como `MED-1017`), `null` si no hubo. Va después de los elementos: una ejecución que falla a medias (código 6) tiene el resultado de cada archivo y después el error, donde la 1.x solo tenía la lista. Un único `upload` que falla también tiene su elemento. El `error` de un archivo fallido es un objeto con esos mismos campos, sin `exit_code` ni `run`: lee `error.message` donde la 1.x tenía el texto. Un error en la línea de comandos (una opción que no existe) es un error `invalid` en el formato pedido, código 2, donde la 1.x solo escribía el texto de clap en stderr.

## Eventos

| 1.x | 2.0 |
|---|---|
| `start` (`schema: 1`) | `start` (`schema: 2`, `dry_run` si el comando lo tiene) |
| `file` | `item` |
| `summary`, y `error` si falló | `end`, con `summary` y `error`; siempre la última línea, también cuando la ejecución falla antes de empezar o se cancela |
| `progress` con `local` o `name` | `progress` con `rel` (comandos de directorio) o `local` |
| `retry` con cuatro formas (`code`, `error`, `status`…) | `retry`: `reason`, `attempt`, `wait_ms`, `status`, `sapi_code` |
| `waiting` con `code` | `waiting` con `sapi_code` |
| `zipping`, `zipped`, `zip_kept` (`path`) | `phase` con `phase: "zipping"`… (`local`) |

## Cancelar

Ctrl-C o SIGTERM terminan ahora la ejecución con `cancelled`: el objeto JSON (o el evento `end`) se cierra con ese error, y el código de salida es `130`. Responder que no a una confirmación (`rm -r`, `trash rm`, `trash empty`, salir en un conflicto de subida) también cancela: código `130`, donde la 1.x salía con `0` (con `aborted: true`) o `2`.

## Archivos a la vez

`upload-dir` y `download-dir` transfieren 4 archivos a la vez por defecto (2 en la 1.x), y `upload` también tiene `-j` (4 por defecto; antes iba de uno en uno). Los items de `upload` llegan en el orden en que acaban los archivos, no en el que se dieron: emparéjalos por `local`. Con `-j 1` vuelven el orden y el ritmo de antes. `upload` sigue yendo de uno en uno cuando dos archivos tendrían el mismo nombre en la nube y, en una terminal, cuando la carpeta ya tiene uno de sus nombres (para preguntar).

## Dónde está la sesión

La 2.0 guarda los secretos de la sesión en el llavero del sistema (Llavero de macOS, Administrador de credenciales de Windows, el Secret Service en Linux) y el resto en `auth.json`; la primera ejecución mueve ahí sola una sesión de la 1.x. Donde no hay llavero (un NAS, un servidor, un binario `--no-default-features`) todo sigue en `auth.json`, como antes. `auth.json` solo ya no es toda la sesión: para copiar una a otra máquina, inicia sesión con `O2CLOUD_KEYCHAIN=0`. Las tareas sin escritorio (cron por SSH) en un ordenador donde también usas `o2cloud` tú pueden no poder abrir el llavero: pon `O2CLOUD_KEYCHAIN=0` en los dos, que deja (y devuelve) la sesión en `auth.json`. Un binario de la 1.x no puede leer una sesión movida al llavero. `status` dice dónde está (`stored`). También nuevo: `config.toml` con valores por defecto para `-j`, `--bwlimit` y `--on-conflict`, y `--profile` para varias cuentas (ver el README).

## Quitado

| 1.x | 2.0 |
|---|---|
| `upload --skip-existing` | `--on-conflict skip` |
| `download-dir --skip-existing` (no hacía nada desde la 1.0) | nada: lo que ya está se salta |
| `fix-jpeg` | `fix` |
| `ls -s uploaded` | `ls -s added` |
| `login --phone` (no hacía nada desde la 1.0) | nada: el número va en la ventana de acceso |

Los tres tipos de acceso se mantienen: la ventana de acceso (web), el acceso avanzado que se renueva sin SMS (app), y `--jsessionid`/`--validationkey` (una sesión tuya).

# Migrar de la 0.x a la 1.0

La 1.0 cambia algunos comportamientos por defecto para que la CLI sea más segura y más fácil de usar desde scripts y apps. Casi todo el mundo solo notará que subir dos veces ya no crea copias. Si llamas a `o2cloud` desde un script u otro programa, lee esta página: aquí está todo lo que puede romper algo y qué hacer en cada caso.

## Resumen

| Tema | 0.x | 1.0 | Qué hacer |
|---|---|---|---|
| [Códigos de salida](#códigos-de-salida) | Todo error sale con `1` | Del `2` al `7` según el tipo de error, `1` para lo demás | Tratar cualquier código distinto de cero como error, igual que antes, o usar los nuevos |
| [Errores con `--json`](#errores-con---json) | Solo `Error: …` en stderr | También `{"error": {…}}` en stdout | Mirar el código de salida antes de leer stdout como resultado |
| [Sesión caducada](#sesión-caducada-y-ventana-de-login) | Abre la ventana de login a mitad de cualquier comando | Solo la abre sola en un terminal; si no, código `4` | Ejecutar `o2cloud login` al recibir un `4` |
| [Mensajes](#menos-líneas-en-stderr) | Una línea por archivo en stderr | Una barra de progreso y un resumen | `-v` para una línea por archivo; `--json` para los resultados |
| [`download-dir` y archivos locales](#download-dir-salta-lo-que-ya-está) | Sin `--skip-existing`, un archivo local que ya estaba era un error | Se salta si tiene el mismo tamaño; una descarga cortada se reanuda | Nada; `--skip-existing` se sigue aceptando |
| [Un archivo que ya está en la nube](#archivos-que-ya-están-en-la-nube) | Se vuelve a subir y O2 Cloud lo llama `nombre (1)` | Mismo tamaño: se salta. Otro tamaño: conflicto (`--on-conflict`) | Añadir `--on-conflict duplicate` para el comportamiento anterior, o tratar el código `5` |

Lo que no cambia:

- **Campos del JSON:** siguen estando los mismos que en la 0.x con `--json`, y significan lo mismo (`id`, `parts`, `skipped`, `action`…). La 1.0 solo añade campos nuevos.
- **Archivos en partes:** se siguen llamando `nombre.001`, `nombre.002`…
- **Configuración y sesión:** siguen en el mismo sitio, así que no hace falta volver a entrar.
- **Archivos locales:** nunca se sobrescriben.

## Códigos de salida

En la 0.x todo error salía con `1`. En la 1.0 el código dice qué falló:

| Código | Significado | `code` en el JSON |
|---|---|---|
| `0` | Hecho | — |
| `1` | Cualquier otra cosa | `api_error`, `io`, `config`, … |
| `2` | Algo que no se puede hacer tal como se pide: argumentos incorrectos, un nombre ambiguo o un cambio que O2 Cloud no permite | `invalid`, `ambiguous` |
| `3` | No encontrado | `not_found` |
| `4` | Sin sesión o sesión caducada | `not_logged_in`, `session_expired`, `auth_failed` |
| `5` | Conflicto: ya hay algo con ese nombre | `conflict` |
| `6` | Fallaron algunos archivos y el resto se hizo | `partial_failure` |
| `7` | Falló la red o O2 Cloud | `network`, `server_error`, `bad_response` |

**Qué hacer:**

- Si tu script solo mira si el código es cero o no, no cambia nada.
- Si mira exactamente si es `1`, que mire si es distinto de cero.
- Con `6` y `7` vale la pena reintentar: relanza el mismo comando; lo que ya está se salta.

## Errores con `--json`

La línea `Error: …` en stderr es la misma que en la 0.x. Con `--json`, la 1.0 además escribe el error en stdout como un único valor JSON, en lugar del resultado:

```json
{ "error": { "code": "session_expired", "message": "Session expired: …", "retryable": false, "exit_code": 4, "run": "3fa9c1d2" } }
```

`upload-dir` y `download-dir` escriben su resultado (una entrada por archivo) antes de decir que fallaron algunos archivos. En ese caso el error ya no se escribe también en stdout, así que stdout siempre tiene un solo valor JSON.

**Qué hacer:**

- No tomes como resultado cualquier JSON que salga por stdout: mira primero el código de salida.
- Si buscas palabras de un mensaje, usa el campo `code` en su lugar. Los mensajes pueden cambiar de redacción; los códigos no.

## Sesión caducada y ventana de login

En la 0.x, con la sesión caducada, cualquier comando abría la ventana de login y esperaba. Una app o un script no tenía forma de saberlo, salvo detectando `→ Opening login window` en stderr.

En la 1.0, la ventana solo se abre sola si hay alguien en un terminal (stdin es un terminal). Si no, el comando para con el código `4` y el mensaje `Session expired: …`. El login de tipo app (el del móvil) se sigue renovando solo, como antes.

**Qué hacer:**

- Con el código `4` (o `code` igual a `session_expired` o `not_logged_in`), ejecuta `o2cloud login` cuando te convenga y luego repite el comando.
- Para mantener el comportamiento de la 0.x, define `O2CLOUD_LOGIN_WINDOW=1`.

## Archivos que ya están en la nube

En la 0.x, `upload`, `upload-dir` y `upload-zip` sin `--skip-existing` lo subían todo, y O2 Cloud guardaba las dos copias, la nueva como `nombre (1)`. Lanzar un comando dos veces duplicaba los archivos.

En la 1.0:

- **Mismo nombre y tamaño:** se salta siempre. Relanzar un comando sigue donde se quedó.
- **Mismo nombre y otro tamaño:** es un conflicto, y lo decide `--on-conflict`:
  - `ask` (por defecto en un terminal): muestra el tamaño y la fecha de las dos copias y pregunta. `upload-dir` pregunta todo antes de subir nada.
  - `fail` (por defecto en otro caso: scripts, apps o mensajes enviados a un archivo): no lo sube y termina con el código `5`.
  - `skip`: deja la copia de la nube (`--skip-existing` hace lo mismo).
  - `overwrite`: reemplaza la copia de la nube. La antigua va a la papelera, pero solo cuando la nueva ya está subida.
  - `duplicate`: el comportamiento de la 0.x.

Con `--json` y `fail`, cada conflicto trae todo lo que una app necesita para preguntar a su usuario:

```json
{
  "local": "fotos/a.jpg", "name": "a.jpg", "folderid": 123, "size": 2400000,
  "modified": "2024-06-02T10:00:00Z", "action": "conflict", "skipped": true,
  "cloud": { "id": 456, "size": 2100000, "modified": "2024-05-01T09:30:00Z" }
}
```

Un archivo en partes lleva `parts` (una lista de IDs) en lugar de `id`.

**Qué hacer:**

- **Para el comportamiento de la 0.x,** añade `--on-conflict duplicate`.
- **En una app,** no pases `--on-conflict` la primera vez. Si sale el código `5`, enseña al usuario cada entrada `conflict` ("tienes a.jpg, 2,4 MB, 02/06/2024; en la nube hay 2,1 MB, 01/05/2024: ¿sobrescribir o ignorar?"). Luego relánzalo con `--on-conflict overwrite` o `--on-conflict skip`. Si las respuestas son distintas para cada archivo, puedes lanzarlo una vez por archivo.
- **En un script** que ya usaba `--skip-existing`, no cambia nada.

## `download-dir` salta lo que ya está

En la 0.x, `download-dir` sin `--skip-existing` contaba como fallo un archivo local que ya estaba (y nunca lo sobrescribía). En la 1.0 siempre salta un archivo local con el mismo tamaño y reanuda una descarga cortada, como hacía `--skip-existing`. Un archivo local con otro tamaño sigue sin sobrescribirse: se avisa y cuenta como fallido.

**Qué hacer:** nada; `--skip-existing` se sigue aceptando. Un script que esperaba esos fallos debería mirar las entradas `skipped`.

## Menos líneas en stderr

La 0.x escribía una línea por cada archivo de `upload-dir` y `download-dir` (`[12/300] 📄 …`, `= … skipped`, cada parte…). La 1.0 muestra una barra de progreso en un terminal, o una línea de estado por minuto si stderr va a un archivo, además de los avisos y el resumen.

**Qué hacer:** añade `-v` para volver a tener la línea por archivo. No leas stderr para saber el resultado: usa `--json`. `-q` deja solo los avisos y los errores.

## Los mensajes de error terminan con el ID de la ejecución

Las líneas `Error: …` terminan ahora con ` [run 3fa9c1d2]`, el ID del log de esa ejecución (mira `debug-report` en el README). Si muestras o comparas mensajes de error, quítalo, o usa `code` y `message` del error en JSON (ahí el mensaje no lleva el ID; está en `run`).

## Para apps: `--json-lines`

No hay que cambiar nada, pero conviene saberlo. En lugar de mirar cuánto ocupa el archivo que se está escribiendo, o cuánto ha leído la CLI del original, una app puede pasar `--json-lines` y leer según ocurren el progreso, el resultado de cada archivo (con el `sha256` de la subida) y los reintentos. Está en el README.

## Valores nuevos en campos que ya existían

La 1.0 añade valores a campos que la 0.x ya escribía. Un programa que rechace valores desconocidos debería aceptar estos:

| Comando | Campo | Valores nuevos |
|---|---|---|
| `upload-dir --json` | `action` | `conflict` |
| `upload-dir --dry-run --json` | `action` | `conflict` |
| `upload`, `upload-dir`, `download`, `download-dir` con `--json` | `ids` (nuevo) | Siempre una lista: el ID del archivo, o los de sus partes |
| `upload --json`, `upload-zip --json` | `action` (nuevo) | `uploaded`, `skipped`, `updated`, `differs`, `conflict` |
| `download --json` | `action` (nuevo) | `downloaded` |
