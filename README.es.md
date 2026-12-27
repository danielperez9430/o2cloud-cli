<p align="center"><img src="docs/banner.png" alt="o2cloud-cli" width="720"></p>

<p align="center">
  <a href="https://crates.io/crates/o2cloud-cli"><img src="https://img.shields.io/crates/v/o2cloud-cli" alt="Crates.io"></a>
  <a href="https://github.com/danielperez9430/o2cloud-cli/actions/workflows/release.yml"><img src="https://github.com/danielperez9430/o2cloud-cli/actions/workflows/release.yml/badge.svg" alt="CI"></a>
  <a href="./LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="Licencia: MIT"></a>
</p>

<p align="center">
  <b>Gestiona tu almacenamiento de O2 Cloud (Telefónica España) desde la terminal.</b><br>
  <a href="README.md">English</a>
</p>

---

## ✨ Funcionalidades

- 🔐 **Inicia sesión** con tu número de teléfono y el código SMS, en la misma ventana de acceso que usa la web de O2 Cloud
- 📂 **Navega** por las carpetas en lista o en árbol, **busca** por nombre, tipo, tamaño, fecha o carpeta, y mira cuánto ocupa cada carpeta (`du`)
- ⬆️ **Sube** archivos, carpetas enteras o una carpeta como `.zip`. Los archivos de más de 4 GB se suben en partes, y las subidas cortadas se reanudan
- 🔁 **Mantén una carpeta al día** con `upload-dir --update`, o hazla espejo con `--delete`, con comprobaciones de seguridad
- ⬇️ **Descarga** un archivo, una carpeta o la cuenta entera, reanudando donde se quedó
- 🗂️ **Organiza**: crea, mueve, renombra y copia (en el servidor), borra a la papelera, y restaura desde ella o la vacía
- 🔗 **Comparte** archivos y carpetas con un enlace público, y quítalo cuando quieras
- 🖼️ **Fotos, vídeos y música** estén donde estén, los momentos y lugares de O2 Cloud, y miniaturas
- 🩹 **Arregla** archivos cuya extensión miente (una foto HEIC llamada `.jpg`) y JPEG que O2 Cloud rechaza
- 🧩 **Para scripts y apps**: salida JSON en todos los comandos (un objeto, o eventos a medida que ocurren) y códigos de salida estables

## 📦 Instalación

Con [Rust](https://rustup.rs) instalado:

```bash
cargo install o2cloud-cli
```

O descarga un binario ya compilado desde las [releases](https://github.com/danielperez9430/o2cloud-cli/releases/latest):

| Tu sistema | Archivo | Necesita |
|---|---|---|
| macOS, Apple Silicon | `o2cloud-aarch64-apple-darwin.tar.gz` | Nada más |
| macOS, Intel | `o2cloud-x86_64-apple-darwin.tar.gz` | Nada más |
| Windows | `o2cloud-x86_64-pc-windows-msvc.zip` | El [runtime de WebView2](https://developer.microsoft.com/microsoft-edge/webview2/) (viene instalado en Windows 11 y en Windows 10 actualizado) |
| Linux con escritorio | `o2cloud-x86_64-linux-desktop.tar.gz` | glibc 2.39 o posterior (Ubuntu 24.04, Debian 13, Fedora 40 o más nuevos), WebKitGTK 4.1 y GTK 3 para la ventana de acceso ([detalles](#detalles-linux)) |
| 🗄️ **Linux sin pantalla** (un NAS, un servidor, un contenedor), Intel/AMD | `o2cloud-x86_64-linux-headless.tar.gz` | Nada: estático, sin ventana de acceso ([iniciar sesión ahí](#️-iniciar-sesión-sin-ventana-de-acceso)) |
| 🗄️ **Linux sin pantalla**, ARM de 64 bits (una Raspberry Pi, muchos NAS) | `o2cloud-aarch64-linux-headless.tar.gz` | Nada: estático, sin ventana de acceso |

En un NAS o un servidor, coge uno **headless** (`uname -m` dice `x86_64` o `aarch64`): el de escritorio no arranca sin WebKitGTK, ni siquiera para comandos que no inician sesión.

```bash
curl -LO https://github.com/danielperez9430/o2cloud-cli/releases/latest/download/o2cloud-x86_64-linux-headless.tar.gz
tar xzf o2cloud-x86_64-linux-headless.tar.gz && sudo install o2cloud /usr/local/bin/
```

En un Linux más antiguo de lo que pide el de escritorio, usa `cargo install` o uno headless.

Cada release trae un archivo `SHA256SUMS` y un registro firmado de dónde se compiló cada archivo ([build provenance](https://docs.github.com/actions/security-guides/using-artifact-attestations-to-establish-provenance-for-builds)). Para comprobar una descarga:

```bash
sha256sum -c SHA256SUMS --ignore-missing
gh attestation verify o2cloud-x86_64-linux-headless.tar.gz -R danielperez9430/o2cloud-cli
```

También necesitas una cuenta de O2 Cloud (una línea móvil de O2 España).

<details id="detalles-linux">
<summary>🐧 Detalles para Linux</summary>

La ventana de acceso funciona en X11 y en Wayland. Instala las librerías con:

| Distribución | Comando |
|---|---|
| Debian, Ubuntu | `sudo apt install libwebkit2gtk-4.1-0 libgtk-3-0` |
| Arch | `sudo pacman -S webkit2gtk-4.1` |
| Fedora | `sudo dnf install webkit2gtk4.1` |

Para compilar con `cargo install` necesitas también los paquetes `-dev` (`libwebkit2gtk-4.1-dev libgtk-3-dev` en Debian y Ubuntu).

- **Sin pantalla** (un servidor, SSH): inicia sesión desde la terminal [con las cookies de un navegador](#️-iniciar-sesión-sin-ventana-de-acceso). Si la ventana no puede abrirse, `login` lo dice y te explica cómo.
- **La ventana se abre en blanco** (algunas configuraciones con NVIDIA): ejecuta `WEBKIT_DISABLE_DMABUF_RENDERER=1 o2cloud login`.

</details>

<details>
<summary>⌨️ Autocompletado en la terminal</summary>

`o2cloud completions <shell>` escribe el script para `bash`, `zsh`, `fish`, `powershell` o `elvish`:

```bash
o2cloud completions bash > ~/.local/share/bash-completion/completions/o2cloud
o2cloud completions zsh > ~/.zfunc/_o2cloud      # con fpath+=(~/.zfunc) antes de compinit en ~/.zshrc
o2cloud completions fish > ~/.config/fish/completions/o2cloud.fish
o2cloud completions powershell >> $PROFILE
```

</details>

<details>
<summary>🛠️ Compilar desde el código</summary>

```bash
git clone https://github.com/danielperez9430/o2cloud-cli
cd o2cloud-cli
cargo build --release
./target/release/o2cloud --help
```

Sin ventana de acceso (sin WebView ni GTK, p. ej. para un NAS): `cargo build --release --no-default-features`, o `cargo install o2cloud-cli --no-default-features`.

</details>

## 🚀 Primeros pasos

```console
$ o2cloud login
→ Opening login window (web login: the session ends after a while without use; enter your phone number there)...
✓ Login successful — tokens saved
Logged in as +34 600000000

$ o2cloud ls
📁 /

  12345679    📁 Documents/  8 files, 3.4 MB
  12345678    📁 Photos/     240 files, 610.2 MB

  1234567890     1.2 MB  notes.pdf

  2 folders, 1 file, 614.8 MB in total

$ o2cloud upload-dir ./vacaciones --folder 12345678
→ Uploading ./vacaciones (24.0 MB) — 12 files, 1 dirs...
  📁 vacaciones/ (created id:12345690)
  ...
✓ Uploaded 12 files to ./vacaciones
```

## 📖 Comandos

| Comando | Qué hace |
|---|---|
| 🔐 `login` | Inicia sesión (abre una ventana de acceso) |
| ℹ️ `status` | Muestra la cuenta y si la sesión sigue activa |
| 🚪 `logout` | Borra la sesión guardada |
| 📂 `ls [carpeta]` | Lista una carpeta (`-t` árbol, `-a` todos los archivos, `-l` fechas, `-s` ordenar, `-n` filtrar, `--folder-only`, `--no-folder`) |
| 🔍 `find [texto]` | Busca archivos y carpetas por nombre, tipo, tamaño, fecha o carpeta (`-n`, `--type`, `--min-size`, `--after`, `--in`, `-s`, `--limit`) |
| 📏 `du [carpeta]` | Cuánto ocupa cada carpeta, de mayor a menor, y cuántas carpetas tiene la cuenta de las 10.000 permitidas (`-d` niveles) |
| ⬆️ `upload <archivo>… [/carpeta]` | Sube archivos a una carpeta (un ID o una ruta como `/Fotos/2024`, que debe existir), `-j` a la vez |
| 📁 `upload-dir <dir>` | Sube una carpeta con todo su contenido (`-j` archivos a la vez, `--ext jpg,mp4`, `--update`, `--update --delete` para hacer espejo, `--dry-run`) |
| 🗜️ `upload-zip <dir>` | Comprime una carpeta y sube el `.zip` (si es grande, en varios zips de menos de 4 GiB) |
| ⬇️ `download <archivo>` | Descarga un archivo (`-o` para la ruta local, o una carpeta donde guardarlo) |
| 📥 `download-dir <carpeta>` | Descarga una carpeta, o `/` para la cuenta entera (`-o <dir>`, `-j`, `--ext`, `--label`, `--update`, `--update --delete` para hacer espejo, `--dry-run`) |
| 🗑️ `rm <archivo o carpeta>…` | Mueve a la papelera (`-r` para carpetas, `-y` para no pedir confirmación) |
| 🔗 `share <archivo o carpeta>` | Crea un enlace público y muestra su URL |
| 📋 `shares` | Lista lo compartido: carpetas y archivos |
| 🚫 `unshare <carpeta o ID de enlace>` | Quita el enlace público de una carpeta, o cualquier enlace por el ID que muestra `shares` |
| 📁 `mkdir <carpeta>` | Crea una carpeta (`-p` para crear también las que falten por encima) |
| 📦 `mv <archivo o carpeta> <carpeta>` | Mueve un archivo o carpeta a otra carpeta |
| 📑 `cp <archivo> <carpeta>` | Copia un archivo en el servidor (`--name` para darle otro nombre; `-r` para una carpeta con todo lo que tiene, `-j` archivos a la vez) |
| ✏️ `rename <archivo o carpeta> <nombre>` | Renombra un archivo o carpeta |
| 🩹 `fix <archivo o carpeta>` | Busca archivos locales cuya extensión no coincide con lo que son, y JPEG que O2 Cloud no puede leer (`--apply` los arregla) |
| 🗂️ `media <tipo>` | Lista las `photos`, `videos`, `music` o `documents` de la cuenta, estén donde estén |
| 🏷️ `labels [etiqueta]` | Lista los momentos, lugares, personas y álbumes de O2 Cloud, o las fotos de una etiqueta; `rename`, `merge`, `add`, `remove` y `cover` los cambian |
| 🙂 `faces [on\|off]` | Si el reconocimiento facial (personas) está activado; activarlo o desactivarlo, como en los ajustes de la web |
| 🖼️ `thumbnails <id>…` | Muestra las miniaturas de estos archivos (fotos, vídeos, PDF) |
| ♻️ `trash` | Lista lo que hay en la papelera; `trash restore <id>…`, `trash rm <id>…` (borrar para siempre), `trash empty` |
| 📊 `quota` | Muestra el espacio usado, libre y en la papelera |
| 🐞 `debug-report` | Genera un informe para adjuntar a una issue ([más](#-reportar-un-problema)) |
| ⌨️ `completions <shell>` | Escribe el script de autocompletado para la terminal (`bash`, `zsh`, `fish`, `powershell`, `elvish`) |

Ejecuta `o2cloud <comando> --help` para ver todas las opciones.

### 🎯 Cómo indicar archivos y carpetas

Donde un comando pide un archivo o una carpeta, puedes usar cualquiera de estas formas:

| Forma | Ejemplo | Significado |
|---|---|---|
| ID | `1234567890` | El que muestran `ls` y `find` |
| Ruta | `/Documentos/notas.pdf` | Empieza por `/`: una ruta exacta desde la raíz |
| Nombre | `notas.pdf` | Sin `/`: se busca en toda la cuenta; tiene que ser único |

Si un nombre coincide con varios archivos, no se hace nada y el CLI lista las coincidencias para que elijas una:

```console
$ o2cloud download notas.pdf
Error: 'notas.pdf' is ambiguous — 2 files have that name:
  1234567890    /notas.pdf
  1234567891    /Documentos/notas.pdf
Use the ID or the full path.
```

## 💡 Ejemplos

<details open>
<summary><b>📂 Navegar y buscar</b></summary>

```bash
o2cloud ls                     # la carpeta raíz
o2cloud ls /Fotos/2024         # una carpeta por ruta
o2cloud ls 12345678            # una carpeta por ID
o2cloud ls -t                  # vista en árbol
o2cloud ls -a                  # todos los archivos, sin carpetas
o2cloud ls -a /Fotos           # todos los archivos dentro de /Fotos
o2cloud ls -l -s date -r       # con fechas, los más nuevos primero (-s ordena de más viejo a más nuevo; -r lo invierte)
o2cloud ls -a -l -s added -r --limit 20   # los 20 últimos archivos añadidos a la cuenta
o2cloud ls -s size -r --limit 10   # los 10 archivos más grandes
o2cloud ls -n '*.heic'         # solo los nombres que encajan con un patrón
o2cloud ls --json | jq '.items[].ids[0]'   # JSON para scripts
o2cloud ls /Fotos --folder-only       # rápido en una cuenta grande (sin totales de subcarpetas)
o2cloud ls --no-folder                # solo las fotos y vídeos que subió la app del móvil
o2cloud find factura           # búsqueda sin distinguir mayúsculas
o2cloud find --type photo --after 2024-06 --before 2024-08   # fotos hechas en junio y julio de 2024
o2cloud find --min-size 1G -s size -r     # archivos de 1 GB o más, los más grandes primero
o2cloud find -n 'IMG_*.heic' --in /Fotos  # por patrón, solo dentro de /Fotos
o2cloud find --added-after 2025-01-01 --type video   # vídeos añadidos desde Año Nuevo
o2cloud du                     # lo que ocupa cada carpeta principal, de mayor a menor
o2cloud du /Fotos -d 2         # dos niveles dentro de /Fotos
```

</details>

<details>
<summary><b>⬆️ Subir</b></summary>

```bash
o2cloud upload ./informe.pdf                     # a la carpeta raíz
o2cloud upload ./informe.pdf --folder 12345679   # a una carpeta (por ID)
o2cloud upload ./a.jpg ./b.jpg /Fotos/2024       # el último argumento dice dónde
o2cloud upload-dir ./vacaciones                  # crea vacaciones/ y sube dentro
o2cloud upload-dir ./vacaciones                  # otra vez: se salta lo que ya está
o2cloud upload-dir ./vacaciones --ext jpg,mp4    # solo estas extensiones
o2cloud upload-dir ./vacaciones --update --dry-run   # qué ha cambiado desde la última subida
o2cloud upload-dir ./vacaciones --update         # sube lo nuevo y lo que ha cambiado
o2cloud upload-dir ./vacaciones --update --delete --dry-run  # qué subiría, actualizaría y borraría el espejo
o2cloud upload-dir ./vacaciones --update --delete    # espejo: manda a la papelera lo que ya no está en local
o2cloud upload-zip ./proyecto                    # sube proyecto.zip (si falla, repetirlo sigue donde se quedó)
o2cloud upload ./disco.iso                       # más de 4 GB: disco.iso.001, disco.iso.002, …
```

</details>

<details>
<summary><b>⬇️ Descargar</b></summary>

```bash
o2cloud download /Documentos/informe.pdf         # se guarda como ./informe.pdf
o2cloud download 1234567890 -o ~/Escritorio/copia.pdf
o2cloud download /disco.iso                      # une disco.iso.001, .002, … en disco.iso
o2cloud download-dir /Fotos -o ~/copia           # ~/copia/Fotos con todas sus subcarpetas
o2cloud download-dir / -o ~/cuenta-o2            # la cuenta entera (por ejemplo, antes de darte de baja)
o2cloud download-dir / -o ~/cuenta-o2            # otra vez: reanuda tras un corte
o2cloud download-dir /Fotos -o ~/copia --update --delete   # un espejo local (ver abajo)
o2cloud download-dir --label 78778466 -o ~/Momentos  # las fotos de un momento, por ID o nombre
```

</details>

<details>
<summary><b>🖼️ Fotos, música y momentos</b></summary>

```bash
o2cloud media photos                             # todas las fotos, estén donde estén
o2cloud media music --json                       # todas las canciones, con sus etiquetas
o2cloud labels --kind moments                    # los momentos de O2 Cloud ("Un día como hoy…")
o2cloud labels --kind places                     # las fotos agrupadas por lugar
o2cloud labels rename 79165101 "Ana"             # ponerle nombre a una persona (en O2, como su web)
o2cloud labels merge 79165095 --into 79165101    # dos personas que son la misma
o2cloud faces                                    # si el reconocimiento facial (personas) está activado
o2cloud faces on                                 # activarlo; las personas aparecen según revisa las fotos
o2cloud faces off                                # desactivarlo: borra las personas y sus nombres (pregunta antes)
o2cloud thumbnails 1234567890 1234567891 --json  # miniaturas de estos archivos
```

</details>

<details>
<summary><b>🔗 Compartir</b></summary>

```console
$ o2cloud share /Fotos/2024
✓ Public link created for /Fotos/2024/ — anyone with it can access it:
https://cloud.o2online.es/share/f/EXAMPLE-TOKEN
  (link 100001; remove it with `o2cloud unshare 100001`)

$ o2cloud shares
LINK ID     USES  URL                                            SHARED
100001         3  https://cloud.o2online.es/share/f/EXAMPLE-TOKEN  /Fotos/2024/
5282331        -  https://cloud.o2online.es/share/EXAMPLE-TOKEN    beach.jpg (+2 more)

$ o2cloud unshare /Fotos/2024
✓ /Fotos/2024/ is no longer shared

$ o2cloud unshare link:5282331
✓ Removed public link 5282331
```

`unshare` acepta el ID de un enlace de `o2cloud shares` o una carpeta compartida (su ruta o su ID). Un número que no es de ningún enlace se toma como ID de carpeta; `link:<id>` solo es el ID de un enlace, y falla si ese enlace ya no existe.

La URL sale sola en la salida estándar, para que los scripts puedan capturarla: `url=$(o2cloud share /notas.pdf)`.

</details>

<details>
<summary><b>🗂️ Organizar y borrar</b></summary>

```bash
o2cloud mkdir /Fotos/2024               # crea una carpeta
o2cloud mkdir -p /Fotos/2024/Verano     # creando también las que falten
o2cloud mv /notas.pdf /Documentos       # mueve un archivo...
o2cloud mv /Fotos/2024 /Archivo         # ...o una carpeta entera
o2cloud rename /Documentos/notas.pdf notas-2024.pdf
o2cloud rename /Archivo/2024 Fotos-2024
o2cloud cp /Documentos/notas.pdf /Copias                 # copia, en el servidor
o2cloud cp /Documentos/notas.pdf /Copias --name vieja.pdf    # con otro nombre
o2cloud cp -r /Fotos/2024 /Copias                        # una carpeta, con todo lo que tiene

o2cloud rm /Documentos/notas-2024.pdf   # un archivo
o2cloud rm /Fotos/viejas -r             # una carpeta y su contenido (pregunta antes)
o2cloud rm /Fotos/viejas -r -y          # lo mismo, sin preguntar (para scripts)
o2cloud rm file:1234567890              # por ID: solo un archivo con ese ID

o2cloud trash                           # lo que hay en la papelera, con sus IDs
o2cloud trash restore 38104027 1625561712   # devolverlos a donde estaban
o2cloud trash rm 1625561712             # borrar uno para siempre (pregunta antes; -y para scripts)
o2cloud trash empty                     # borrar todo lo que hay para siempre (pregunta antes)
```

</details>

<details>
<summary><b>🩹 Arreglar archivos</b></summary>

```bash
o2cloud fix ./fotos             # lista los archivos cuya extensión miente, los JPEG que O2 Cloud rechaza y los nombres que cambia
o2cloud fix ./fotos --apply     # los renombra y repara los JPEG, conservando sus fechas
```

</details>

## ⚠️ A tener en cuenta

> [!NOTE]
> **Una sesión termina cuando no se usa durante un rato** (unas dos horas en nuestras pruebas; una en uso continuo duró más de 14 horas), y el login por defecto no la renueva. Cuando caduca, el siguiente comando que ejecutes en una terminal vuelve a abrir la ventana de acceso. Sin terminal (un script o una app) se para con el código de salida 4: ejecuta `o2cloud login`. `o2cloud status` te dice si la tuya sigue activa. Un `upload-dir` largo que se encuentra la sesión caducada se para, y al volver a ejecutarlo sigue donde lo dejó. El [login avanzado](#-avanzado-mantener-la-sesión-sin-sms) se renueva solo.

> [!WARNING]
> **Los enlaces compartidos son públicos**: cualquiera con la URL puede abrir el archivo o la carpeta. Compartir la carpeta raíz no se permite, porque publicaría la cuenta entera.

- **Lo que borras va a la papelera**, y se puede recuperar: `o2cloud trash` la lista y `o2cloud trash restore <id>` devuelve una carpeta (con todo lo que tiene) o un archivo a donde estaba. Lo que hay dentro de una carpeta de la papelera no sale por separado; vuelve con la carpeta. Una carpeta vuelve como `nombre (1)` si en su sitio vuelve a haber una carpeta con ese nombre, y un archivo, junto a otro más nuevo con su nombre (se quedan los dos). O2 Cloud borra para siempre lo que hay en la papelera pasado un tiempo (60 días; lo dice `quota`).
- **Una cuenta puede tener como mucho 10.000 carpetas** en total, se creen en las subidas que se creen, sin contar la raíz (crear una más falla con `FOL-1035`), y **las de la papelera también cuentan** hasta que se borran para siempre. `upload-dir` cuenta las carpetas que necesita una subida antes de empezar: si no caben, no empieza (con `--dry-run` lo avisa; su resumen JSON lleva `new_folders`). Un directorio con más se sube con `upload-zip`: un zip no gasta carpetas. Las de la papelera se liberan con `o2cloud trash rm <id>` o `o2cloud trash empty`. Los dos preguntan antes (o llevan `-y`) y no se pueden deshacer. `trash rm` solo acepta IDs que la papelera lista en ese momento y que no están en uso, porque O2 Cloud borraría cualquier cosa que se le diera; si el mismo ID es una carpeta y un archivo, indica `folder:<id>` o `file:<id>`.
- **No se sobrescribe nada**: `download` nunca reemplaza un archivo local, y `mkdir`, `mv`, `cp` y `rename` no crean un segundo elemento con el mismo nombre en el mismo sitio.
- **Repetir una transferencia sigue donde se quedó**: las subidas se saltan lo que ya está, y las descargas se reanudan.
- **Lo recién subido tarda hasta un minuto en aparecer** en los listados. Sus IDs funcionan al momento.
- **Muchas fotos van más rápido con `-j`**: O2 Cloud procesa cada foto antes de responder (cerca de un segundo cada una), así que `upload` y `upload-dir` envían 4 a la vez (`-j 4`, hasta 8; `-j 1`, una detrás de otra). En nuestra prueba, 24 fotos de unos 9 MB tardaron 38 s con `-j 1` y 8,5 s con `-j 8` (los archivos que O2 Cloud no procesa pasaron de 18 s a 5 s).
- **`--bwlimit 10M`** limita la velocidad de subida o descarga, como el de rsync (en bytes por segundo: `10M` son unos 84 Mbit/s; con `-j`, las transferencias se lo reparten).
- **`cp -r` copia una carpeta en el servidor**, sin descargar nada: crea las carpetas y luego copia los archivos de 4 en 4 (`-j`, hasta 8; unos 12 archivos por segundo en nuestra prueba). No copia una carpeta dentro de sí misma, ni con un nombre que ya esté en el destino (`--name` le da otro), ni si no cabría en el límite de carpetas o de 20 niveles. Si falla un archivo, lo copiado hasta entonces va a la papelera; si la cortas con Ctrl-C, dice dónde quedó la copia a medias. No se usa la copia de carpetas de O2 Cloud: en nuestras pruebas, tras unas cuantas copias respondía que había copiado la carpeta, pero solo creaba sus carpetas, sin ningún archivo.

<details>
<summary><b>⬆️ Subir: archivos que ya están, <code>--update</code> y conflictos</b></summary>

- **Archivos que ya están:** `upload`, `upload-dir` y `upload-zip` se saltan un archivo (o una parte) que la carpeta de destino ya tiene con el mismo nombre y tamaño (no se compara el contenido), así que volver a ejecutarlos sigue donde se quedaron. Un archivo con el mismo nombre pero otro tamaño (entero, o en partes, también si cruzó el límite de 4 GiB) es un conflicto, que decide `--on-conflict`:
  - `ask` (por defecto en una terminal): muestra el tamaño y la fecha de las dos copias y pregunta: sobrescribir, saltar, sobrescribir todos, saltar todos o salir (que cancela la ejecución: código 130). `upload-dir` lo pregunta todo antes de subir nada, así que después sigue solo.
  - `fail` (por defecto en lo demás: un script, una app, o con los mensajes enviados a un archivo): no lo sube y termina con el código 5. En JSON el elemento lleva `"action": "conflict"`, el `size` y `modified` locales, y `existing` con los `ids`, `size` y `modified` de la copia de la nube, para que una app pueda preguntar a su usuario y repetir con `overwrite` o `skip`.
  - `skip`: deja la copia de la nube como está (`"action": "skipped"`, `"reason": "differs"`).
  - `overwrite`: sube la versión nueva y, cuando ha funcionado, manda la antigua a la papelera y le da su nombre a la nueva (`"action": "updated"`, con `replaced`).
  - `duplicate`: lo sube todo igualmente, como antes de la 1.0: O2 Cloud guarda las dos y llama a la nueva `nombre (1)`, y lo que ya estaba se vuelve a subir.
- **`upload-dir --update`** sube también los archivos que han cambiado en local: otro tamaño, o una fecha de modificación más de 2 segundos posterior a la que tenía la copia de la nube al subirse. Primero sube la versión nueva y, solo si ha funcionado, manda la antigua a la papelera y le da su nombre a la nueva, así que una subida fallida deja la versión antigua intacta. Un archivo más antiguo en local que en la nube se deja como está, aunque tenga otro tamaño: `--update` nunca pone una versión antigua encima de una más nueva. `overwrite` y `--update` reemplazan también un archivo del mismo tamaño que es más nuevo en local (un contenedor o una base de datos que ha cambiado por dentro). Los archivos se comparan por nombre, tamaño y fecha, no por contenido. `--dry-run` muestra qué haría: conviene ejecutarlo antes en una carpeta grande.
- **Una subida a la que O2 Cloud no responde puede haber llegado igualmente.** Cuando O2 Cloud responde `502`/`504` después de enviar el archivo (o la parte) entero, la conexión muere esperando la respuesta, o la respuesta no se puede leer, puede que lo haya guardado igualmente (se ha visto aparecer minutos después de un `504`). En vez de fallar, `upload`, `upload-dir` y `upload-zip` esperan a que aparezca en su carpeta: 2 minutos, más 4 por GB, hasta 20 (`O2CLOUD_LANDED_WAIT` lo cambia, en segundos). Solo se toma por ese archivo si tiene su nombre, tamaño y fecha y se subió después de enviarlo (nunca una copia antigua que se está reemplazando); entonces la ejecución sigue. Si no aparece, falla como antes, diciendo que conviene esperar un rato antes de repetirla; tras dos esperas en vano en una ejecución, ya no espera a las demás. `--format jsonl` tiene un evento `waiting` (`reason: "unanswered"`, `patience_s`).
- **`upload-zip` sube un directorio grande en varios zips.** Hasta 4 GiB hace un solo zip, `nombre.zip`. Cuando podría ocupar más, hace `nombre.001.zip`, `nombre.002.zip`…, cada uno de menos de 4 GiB, y sube y borra cada uno antes de hacer el siguiente, así que en el disco solo hace falta sitio para uno (un archivo de más de 4 GiB va en un zip propio, tan grande como el archivo, que se sube en partes). Cada uno se abre por sí solo con los archivos que lleva: para restaurarlo todo, descomprímelos todos en la misma carpeta. Si uno falla, la ejecución para ahí; el mismo comando sigue desde ese, sin volver a hacer los ya subidos (salvo que ya no estén en esa carpeta de la nube o hayan cambiado sus archivos). Si el directorio cambia después de una subida completa, repetirla puede dar otro número de zips: borra antes los antiguos. `--single` hace un solo zip por grande que sea, y necesita sitio para todo.
- **`upload-zip` conserva su zip hasta que termina la subida.** Crea el `.zip` en una carpeta propia (`O2CLOUD_ZIP_DIR`, o la carpeta de caché del usuario: `~/Library/Caches/o2cli/zips` en macOS, `~/.cache/o2cli/zips` en Linux, `%LOCALAPPDATA%\o2cli\zips` en Windows) y lo borra cuando está subido. Si la subida falla (un zip grande se sube en partes, y O2 Cloud puede responder con un error al final de una), el zip se conserva, y el mensaje dice dónde: volver a ejecutar el mismo `upload-zip`, con el directorio sin cambios (los mismos archivos, tamaños y fechas), sube ese mismo zip y se salta las partes ya subidas, en vez de comprimir de nuevo. Si el directorio ha cambiado, vuelve a comprimir y lo avisa; las partes del zip anterior son entonces otra versión (un conflicto, como con cualquier archivo). `--discard` borra el zip conservado (aunque el directorio ya no exista); uno guardado más de 30 días, o uno a medias de una ejecución cortada hace más de 2 días, lo borra el siguiente `upload-zip`. Un directorio que contiene esa carpeta (`upload-zip ~`) se comprime sin ella. `O2CLOUD_ZIP_DIR` tiene que ser una carpeta que solo tú puedas modificar. Los archivos ya comprimidos (fotos, vídeos, música, archivos comprimidos, documentos de Office) se guardan tal cual en vez de comprimirlos otra vez, que es mucho más rápido. En JSON, `local` es la ruta del zip en esa carpeta; `--format jsonl` tiene eventos `phase`: `zipping` (`files`, `bytes`), `zipped` (`local`, `size`), y `zip_kept` cuando se conserva.
- **Lo subido hace un momento:** `upload`, `upload-zip` y `upload-dir` recuerdan lo que ha subido este ordenador y esperan (hasta 2 minutos) a que aparezca en los listados antes de decidir, así que repetirlos enseguida, por ejemplo tras caducar la sesión, no sube esos archivos dos veces. Lo subido desde otro sitio hace unos segundos puede no verse todavía.
- **Lo que se salta:** `upload-dir` se salta los archivos y carpetas ocultos (`.git`, `.DS_Store`…), porque O2 Cloud los rechaza, y los que el sistema guarda para sí (`Thumbs.db`, `desktop.ini`, `$RECYCLE.BIN`…). `upload-zip` los incluye dentro del zip. Tampoco envía archivos `.jpg`, `.jpeg`, `.png`, `.gif`, `.webp` o `.heic` vacíos (O2 Cloud rechaza las imágenes vacías); los demás archivos vacíos sí se suben.
- **Enlaces simbólicos:** los enlaces a archivos se siguen; los enlaces a carpetas se saltan con un aviso, para que un enlace a una carpeta superior no provoque un bucle infinito. Un enlace a algo que ya no existe se salta.

</details>

<details>
<summary><b>🔁 Espejo con <code>upload-dir --update --delete</code></b></summary>

Cuando terminan las subidas, lo que tiene la carpeta de la nube y ya no tiene el directorio (archivos y carpetas enteras, como copias llamadas `nombre (1)`, una carpeta movida o borrada en local, o archivos subidos desde la web) va a la papelera de O2 Cloud, desde donde aún se puede recuperar. Solo dentro de la carpeta a la que se sube el directorio, nunca por encima. Los nombres se comparan como los guarda O2 Cloud.

**Copias con exactamente el mismo nombre:** dos subidas de un archivo a la vez pueden dejar en la carpeta varias copias con su nombre exacto (no `nombre (1)`), y entonces `download` dice que es ambiguo. `--delete` manda las sobrantes a la papelera y conserva la más antigua, pero solo si todas son iguales entre sí y al archivo local: mismo tamaño, la misma fecha que el local y la misma fecha de creación, comprobado de nuevo con un listado recién pedido de la carpeta (uno por carpeta en cada ejecución). Si alguna difiere, se dejan todas (pueden ser archivos distintos). Sin `--delete` solo se avisa, de cada archivo con sus IDs para `o2cloud rm <id>` (`--json` los lleva como `duplicates`).

**Nunca se borra** (y se avisa, salvo lo primero): archivos y carpetas ocultos y del sistema (`.git`, `Thumbs.db`…, que `upload-dir` tampoco sube), ni una carpeta que tenga alguno; las partes de un archivo subido en partes; la copia temporal de un reemplazo (`*.o2-replacing-*`), ni una carpeta que la tenga; nada que tenga ese nombre en el disco local (un enlace, otras mayúsculas, un nombre que supera los límites de O2 Cloud); un nombre que solo se diferencia de uno local en mayúsculas, espacios o emoji; la copia que guarda O2 Cloud de un archivo o carpeta local cuyo nombre cambia (`"a.jpg"` se guarda como `a.jpg`, ver más abajo), aunque sus copias `nombre (1)` sí se borran; y lo que tenga en la nube una carpeta local sin ningún archivo dentro (si no, un disco sin montar la vaciaría).

**Un disco o una carpeta compartida de red** (`D:\`, `\\NAS\carpeta`) no tiene nombre propio, así que su contenido va directamente a la `--folder` indicada, y `--delete` hace el espejo sobre esa misma carpeta. Esa carpeta no puede ser la raíz de la cuenta; la ejecución lo avisa antes de empezar, la regla de la mitad se aplica tenga los archivos que tenga, y si nada de la carpeta tiene un nombre que tenga la carpeta compartida, se para, también con `--delete-max` (indica la carpeta donde está su copia, o una vacía).

**Salvaguardas:**
- Lo que se borraría se calcula con el listado del propio servidor (no con la caché) antes de subir nada, y otra vez justo antes de borrar, leyendo de nuevo el directorio: solo se borra aquello en lo que coinciden los dos, así que nada que haya cambiado entretanto se borra con un plan viejo.
- No se borra nada si una subida falló, fue un conflicto o se dejó fuera por los límites de O2 Cloud de nombres o profundidad (si no, una carpeta renombrada que no llegó a subirse perdería las dos copias).
- Antes de borrar, pregunta al registro de cambios de O2 Cloud (a los 10 s: tarda unos segundos en reflejar un cambio) qué ha cambiado en la cuenta desde el plan, aparte de las subidas de esta ejecución. Un archivo cambiado, movido o renombrado entretanto no se borra; y si ha cambiado algo, no se borra ninguna carpeta, porque podría tener dentro un archivo nuevo o movido. Las carpetas se borran como con `rm -r`. Algo subido desde otro sitio en los últimos segundos antes de borrar una carpeta aún puede irse con ella, a la papelera.
- Más de 1.000 archivos y carpetas, o sin `--delete-max` más de la mitad de los archivos de la carpeta de la nube, para la ejecución antes de subir nada; `--delete-max <n>` permite hasta `n` (y entonces no se aplica la regla de la mitad). Si el segundo plan supera el límite, no se borra nada.
- Dos nombres locales que O2 Cloud guardaría como uno (`a😀.jpg` y `a.jpg`, o `"a.jpg"` y `a.jpg`), o que solo se diferencian en cómo están codificadas sus tildes: la subida sigue, pero no se borra nada, porque no se puede saber qué copia de la nube es cuál. Se rechaza un directorio sin archivos, o cuyo propio nombre tenga emoji o comillas alrededor.
- Siempre que se retienen los borrados por uno de estos motivos, se dice por qué y la ejecución termina como parcial (código 6); el resumen JSON lleva los motivos en `delete_withheld`.
- `--delete` no se puede usar con `--ext`. `--dry-run -v` lista lo que borraría; cada borrado también se avisa cuando ocurre.

</details>

<details>
<summary><b>🔁 Espejo local con <code>download-dir --update --delete</code></b></summary>

Lo contrario de `upload-dir --update --delete`: la carpeta local queda como la de la nube.

- **`--update`**: un archivo local de otro tamaño, o más antiguo que la copia de la nube (por más de 2 s), se sustituye por el de la nube. Uno de otro tamaño pero más nuevo aquí se deja (`skipped`, `reason: "older"`): puede ser un cambio tuyo aún sin subir. Si falta una fecha y los tamaños difieren, también se deja (`reason: "differs"`). La copia nueva se escribe primero a su lado y solo ocupa su sitio si el archivo local no ha cambiado mientras tanto; la sustituida va a `.o2cloud-trash/<fecha>/` (abajo), no se pierde.
- **`--delete`** (con `--update`): lo que la carpeta local tiene y la de la nube no **se aparta, no se borra**: va a `.o2cloud-trash/<fecha>/` dentro de la carpeta, con su ruta, para poder recuperarlo; borra esa carpeta cuando estés seguro. Las carpetas que la nube no tiene se quitan cuando quedan vacías (una con algo que se deja dentro, como `.DS_Store`, se queda). Solo dentro de la carpeta descargada (para `/`, la propia carpeta de `-o`).
- **Nunca se tocan**: los archivos y carpetas ocultos y de sistema (`.git`, `.DS_Store`, `Thumbs.db`…, una descarga en curso), ni lo que hay bajo una carpeta enlazada (symlink). `.o2cloud-trash` también es oculta, así que ni `upload-dir` ni `upload-zip` la suben.

**Protecciones**, como en `upload-dir --delete`:
- Lo que se aparta se calcula antes de descargar nada, con el listado de la cuenta (esperando a lo subido en los últimos minutos; si algo aún no aparece, se para y pide repetir), y otra vez tras las descargas, con el listado del propio servidor (no la caché) y la carpeta tal como esté entonces: solo se aparta lo que coincide en los dos, y solo si no ha cambiado desde entonces.
- No se aparta nada si falló alguna descarga.
- Más de 1.000 archivos, o sin `--delete-max` más de la mitad de los archivos de la carpeta local (y más de 20), para la ejecución antes de descargar nada; `--delete-max <n>` permite hasta `n`. Una carpeta de la nube sin archivos nunca vacía la local.
- Lo que se retiene se dice, y la ejecución termina como parcial (código 6), con los motivos en `delete_withheld`.
- `--delete` no va con `--ext`. `--dry-run -v` lista lo que actualizaría y apartaría.

</details>

<details>
<summary><b>⬇️ Descargar</b></summary>

- **`download-dir`** recrea la carpeta dentro de `-o` (la cuenta entera, `/`, va directamente dentro, con las fotos de la app del móvil), con sus subcarpetas vacías, y une los archivos que este CLI subió en partes (los volúmenes `x.001`, `x.002`… propios de alguien, subidos como archivos, se descargan tal cual). Cada archivo se escribe en un `.<id>.o2part` oculto a su lado y se renombra al terminar, con la fecha que tenía al subirse. Los archivos que ya están con el mismo tamaño se saltan, y una descarga cortada se reanuda donde se quedó; uno de otro tamaño se deja como está, salvo con `--update` (ver el espejo local arriba). `--dry-run` dice qué descargaría, reanudaría, saltaría o dejaría como está, sin una petición por archivo.
- **Nombres** que tu sistema no admite se ajustan (caracteres de control; en Windows también `<>:"|?*`, puntos y espacios finales, y `CON`…). Dos nombres que solo se diferencian en mayúsculas o en cómo están codificadas sus tildes reciben el ID del archivo, para que no se pierda nada en un disco que no distingue mayúsculas; `--json` los marca como `renamed`. Una carpeta subida desde aquí con emoji en el nombre se encuentra con su propio nombre, sin volver a descargarla al lado.
- **`download`** nunca sobrescribe un archivo local. Sin `-o`, solo usa el nombre del archivo, nunca un directorio enviado por el servidor. Escribe el archivo en su sitio con un `.<nombre>.o2dl` oculto al lado mientras está incompleto: si se corta, el mismo comando lo reanuda. El archivo terminado recibe la fecha que tenía al subirse.
- **Una conexión que se queda muerta** (un portátil que se suspende, un cambio de wifi) se abandona tras 2 minutos sin datos, con el código 7; al volver a ejecutar el comando sigue donde se quedó.

</details>

<details>
<summary><b>📦 Archivos de más de 4 GB</b></summary>

4 GiB (4.294.967.296 bytes) es lo máximo que O2 Cloud acepta en una subida: un archivo de hasta ese tamaño se sube entero (también uno hecho con `split -b 4G`), y los más grandes se suben en partes de 4000 MiB llamadas `nombre.001`, `nombre.002`, … `download nombre` las une, y también `cat nombre.0* > nombre` (o 7-Zip) si las has descargado de otra forma. `download` no las une si falta una parte o alguna no corresponde a las demás.

`rm`, `mv`, `rename`, `cp` y `share` también aceptan el archivo por su propio nombre y actúan sobre todas sus partes; indicar una de sus partes sola (`nombre.002`) se rechaza, porque rompería el archivo (su ID sigue funcionando). Subir un archivo en partes donde ya hay partes de uno con el mismo nombre lo reanuda si son partes de este mismo archivo (mismo tamaño y fecha), y si no es otra versión: un conflicto, o se reemplaza con `--update`. Una parte que está dos veces (una ejecución cortada entre enviarla y que O2 Cloud la liste la vuelve a enviar) se reanuda con su copia más antigua y, cuando O2 Cloud lista las dos, la copia sobrante va a la papelera (`duplicates_trashed` en `--json`; `--dry-run` la lista como `duplicates`). Mientras tanto, `download` usa la copia más antigua y `download-dir` descarga las partes tal cual. Las copias con fechas distintas no se toman por la misma parte: el error dice qué parte es y sus IDs, para mandar la equivocada a la papelera. Un archivo que ha crecido por encima del tamaño de parte (o ha bajado de él) reemplaza sus partes antiguas (o el archivo entero) con `--update`. Un `nombre.001` que es un archivo local junto a `nombre` nunca se toma por una parte suya.

</details>

<details>
<summary><b>🔤 Nombres, emoji y límites de O2 Cloud</b></summary>

- **Tildes, se codifiquen como se codifiquen:** macOS da los nombres de algunos discos con las tildes descompuestas (`e` + `´`), mientras que Windows, los móviles y la web las envían compuestas (`é`). O2 Cloud guarda cada una tal como llega, así que para él pueden ser dos nombres. Las subidas los emparejan igualmente: un `canción` local encuentra el `canción` de la nube esté como esté, y lo que ya está allí conserva su nombre de la nube. Los archivos y carpetas nuevos se nombran con las tildes compuestas. `upload-dir --delete` los compara igual.
- **Emoji en los nombres:** O2 Cloud quita los emoji y otros caracteres fuera del plano básico de Unicode de los nombres de archivos y carpetas (`foto 😀.jpg` se guarda como `foto .jpg`). Las subidas lo avisan, y comparan los nombres como los guarda O2 Cloud, así que esos archivos no se vuelven a subir. Un nombre sin nada más antes de la extensión (`😀.jpg`), o una carpeta llamada solo con emoji, no se puede subir: renómbralo antes (O2 Cloud guardaría esa carpeta sin ningún nombre; el CLI ya funciona con una creada desde otro sitio).
- **Comillas alrededor del nombre, un punto final:** O2 Cloud también quita las comillas que envuelven un nombre (`"a.jpg"` y `'a.jpg'` se guardan como `a.jpg`, una carpeta `"fotos"` como `fotos`) y un punto final del nombre de un archivo (`a.` se guarda como `a`); las comillas dentro de un nombre (`a"b.jpg`) y los demás símbolos se mantienen. Estos nombres salen de scripts o copias de webs que guardaron las comillas del nombre de una descarga. El CLI no los encuentra luego con su propio nombre, así que cada `upload-dir` los volvía a enviar y O2 Cloud guardaba una copia `nombre (1)` (una carpeta entera nueva, si es una carpeta). Ahora `upload-dir` y `upload` lo avisan, y `--delete` conserva la copia de O2 Cloud (no sus copias `(1)`). La solución es renombrarlos: `o2cloud fix ./copia --apply` les pone el nombre que guarda O2 Cloud (y la extensión correcta, si estaba mal), salvo que ese nombre ya exista, que dos fueran a quedarse con él, o que fuera a quedar oculto o vacío (la carpeta que le das solo se revisa, no se renombra; los archivos tan grandes que se suben en partes se dejan como están, porque sus partes conservan el nombre); después un `upload-dir --update --delete` los encuentra y manda las copias `(1)` a la papelera (si son más de la mitad de la carpeta, primero `--dry-run -v` y luego `--delete-max <n>`). Un nombre hecho solo de comillas (`""`) no se puede subir.
- **Límites:** el nombre de un archivo puede tener hasta 255 bytes en UTF-8 (255 letras normales, pero solo 129 `ñ` u 87 `日`), el de una carpeta hasta 255 caracteres, y las carpetas pueden bajar 20 niveles desde la raíz. No hay límite para la ruta completa, porque O2 Cloud guarda nombres, no rutas. `upload-dir` deja fuera (y avisa de) lo que no cabe en vez de pararse a medias, y `mkdir`, `rename` y `upload` dicen qué límite se ha superado.
- **Rutas largas en Windows:** las rutas locales de más de 260 caracteres funcionan sin activar `LongPathsEnabled`.

</details>

<details>
<summary><b>🩹 Tipos de archivo, <code>fix</code> y lo que O2 Cloud rechaza</b></summary>

- **O2 Cloud revisa lo que guarda:** los archivos vacíos o dañados, o cuyo contenido no coincide con su extensión (una foto HEIC llamada `.jpg`), se rechazan con `MED-1050` o `MED-1000`, siempre, así que reintentar no sirve. Cuando una subida falla así, el error dice qué es el archivo.
- **Extensiones que mienten:** Instagram guarda sus fotos como WebP con nombre `.jpg`, y una foto HEIC de un iPhone a menudo acaba llamándose `.jpg`. Windows y otros visores no pueden abrirlas, y O2 Cloud rechaza una HEIC llamada `.jpg`. `o2cloud fix ./fotos` las encuentra por sus primeros bytes (fotos: JPEG, PNG, GIF, WebP, HEIC, AVIF, BMP, TIFF; también vídeos, audio y PDF), y `--apply` les pone la extensión correcta. Si el nombre correcto ya está ocupado, se deja como está y se avisa. Los archivos que podrían ser una cosa u otra (un M4A en un contenedor MP4 genérico, un FLAC con etiqueta ID3) se dejan como están.
- **JPEG rechazados con `MED-1000`:** algunos programas dividen un perfil de color grande en trozos marcados todos como "1 de 1"; los visores lo aguantan, O2 Cloud no. `fix --apply` corrige esas marcas en el propio archivo (unos 12 bytes; la imagen y la fecha del archivo se conservan).
- **Lo que O2 Cloud muestra como fotos, vídeos y música** (comprobado en vivo; se guía por la extensión): fotos son `.jpg`/`.jpeg`, `.png`, `.gif`, `.webp` y `.heic`; vídeos `.mp4`, `.mov`, `.avi`, `.mkv` y `.webm`; música `.mp3`, `.m4a` y `.wav`. Todo lo demás, entre ello `.avif`, `.bmp`, `.tif`, `.3gp`, `.flac`, `.ogg` y `.opus`, se guarda como archivo normal: sin miniatura, reproductor ni duración. El vídeo `.3gp` de un móvil antiguo, por ejemplo, solo se muestra como vídeo si se llama `.mp4`. `fix` avisa cuando el nombre correcto es uno que O2 Cloud guarda como archivo normal.

</details>

## 🧩 Para scripts y apps

Todos los comandos aceptan `--format json` (o `--json`): un único objeto JSON en stdout por ejecución, escrito a medida que avanza, así que un listado de toda la cuenta no espera a tenerla entera (ni la guarda en memoria). `--format jsonl` (o `--json-lines`) escribe un objeto JSON por línea a medida que ocurren las cosas, para una app que sigue una transferencia. Los mensajes y el progreso van a stderr. El formato completo, campo a campo, está en [docs/SCHEMA.md](docs/SCHEMA.md); `o2cloud capabilities --json` dice qué versión de él escribe este binario, y sus comandos.

```console
$ o2cloud upload ./pelicula.mkv /Videos --json 2>/dev/null | jq .
{
  "schema": 2,
  "command": "upload",
  "run": "3fa9c1d2",
  "items": [
    { "kind": "file", "action": "uploaded", "ids": [1234567890], "name": "pelicula.mkv",
      "path": "/Videos/pelicula.mkv", "folderid": 12345678, "local": "/home/ana/pelicula.mkv",
      "size": 1048576, "sha256": "9f2c…" }
  ],
  "summary": { "files": 1, "uploaded": 1, "updated": 0, "skipped": 0, "conflict": 0, "failed": 0, "bytes": 1048576 }
}
```

- `items`: uno por cada archivo, carpeta, enlace… listado o tratado. Los mismos nombres significan lo mismo en todas partes: `kind`, `action` (lo que se hizo: `uploaded`, `skipped`, `deleted`…), `reason` (por qué se saltó: `same`, `older`, `differs`, `empty`), `ids` (siempre una lista: varios para un archivo guardado en partes), `name`, `path` (en la nube), `folderid`, `local` (en este ordenador, absoluta), `rel` (dentro del directorio transferido), `size`, y fechas en ISO 8601 UTC.
- `summary`: recuentos y totales.
- `error`: solo si la ejecución falló, después de los elementos que llegó a tratar. Una ejecución que falla a medias da igualmente el resultado de cada archivo; un archivo que falló lleva su propio `error`.
- Una simulación (`--dry-run`) lleva `"dry_run": true` y usa las mismas palabras para lo que haría.

```json
{ "code": "server_error", "message": "…", "retryable": true, "status": 502, "sapi_code": null, "exit_code": 7, "run": "3fa9c1d2" }
```

Un error dice de qué tipo es (`code`), si volver a intentarlo puede funcionar (`retryable`) y qué respondió O2 Cloud: su `status` HTTP y su código SAPI (`sapi_code`, como `MED-1017`), `null` si no hubo. Un error en la propia línea de comandos sale igual (`invalid`, código 2) cuando se pidió un formato JSON.

Cuando la sesión ha caducado, la ventana de acceso solo se abre sola en una terminal. Un script o una app recibe el código 4, y entra con `o2cloud login` cuando decida (con `O2CLOUD_LOGIN_WINDOW=1` se abre igualmente).

> **¿Vienes de la 1.x?** La 2.0 cambió la salida JSON (esquema 2) y quitó opciones que se mantenían para scripts antiguos: mira [MIGRATING.es.md](MIGRATING.es.md).

<details>
<summary><b>🚦 Códigos de salida</b></summary>

| Código | Significado | `code` en JSON |
|---|---|---|
| `0` | Hecho | |
| `1` | Cualquier otra cosa | `io`, `config`, `api_error`, `login_window`… |
| `2` | Una petición que no hará tal como se da (argumentos erróneos, un nombre ambiguo, un cambio que O2 Cloud no permite) | `invalid`, `ambiguous` |
| `3` | No encontrado | `not_found` |
| `4` | Sin sesión o sesión caducada: ejecuta `o2cloud login` | `not_logged_in`, `session_expired`, `auth_failed` |
| `5` | Conflicto: ya hay algo con ese nombre | `conflict` |
| `6` | Algunos archivos de la ejecución fallaron y el resto se hizo: repítela, lo que ya está se salta | `partial_failure` |
| `7` | Falló la red u O2 Cloud: merece la pena reintentar más tarde | `network`, `server_error`, `bad_response` |
| `130` | Cancelado: Ctrl-C, SIGTERM, o una confirmación respondida que no | `cancelled` |

`retryable` es `true` para 6 y 7. Una ejecución cancelada cierra igualmente su JSON: el objeto (o el evento `end`) con `cancelled`, en 2 s como mucho aunque el programa que lo lee haya dejado de leer. Un fallo interno (un bug) lo cierra con el código `crash` (salida 101). Con `--format json` el objeto se escribe en bloques de 64 KB; para seguir una ejecución larga línea a línea, usa `jsonl`.

</details>

<details>
<summary><b>📡 Eventos de <code>--format jsonl</code></b></summary>

```json
{"event":"start","schema":2,"command":"upload-dir","run":"3fa9c1d2","dry_run":false,"files":3,"bytes":40000004}
{"event":"progress","rel":"grande.bin","bytes":8126464,"size":20000000}
{"event":"item","kind":"file","action":"uploaded","ids":[1615362889],"name":"grande.bin","rel":"grande.bin","size":20000000,"sha256":"9f2c…"}
{"event":"end","summary":{"files":3,"uploaded":3,"skipped":0,"conflict":0,"failed":0}}
```

- `start` es siempre la primera línea: la ejecución, con `files` y `bytes` cuando se saben (`upload-zip` empieza con el zip aún por hacer: `null`), y la versión del formato, `schema`. Una petición repetida antes de saberse los totales va justo después.
- `item` es un elemento, como en `--format json`. Un archivo subido entero en esta ejecución lleva su `sha256`, calculado mientras se lee para enviarlo.
- `progress` llega como mucho cuatro veces por segundo por archivo, con los bytes movidos hasta el momento. Nombra el archivo como su elemento: `rel` en `upload-dir` y `download-dir`, `local` (absoluta) en `upload` y `download`.
- `retry`: una petición se repite, con `reason` (`busy`, `server`, `connection`, `validating`, `outage`), `attempt`, `wait_ms`, `status` y `sapi_code`.
- `waiting`: se espera a un archivo, con `name` y `reason` (`validating`: O2 Cloud aún lo está comprobando; `unanswered`: una subida sin respuesta, a la que se espera a que aparezca, `patience_s`).
- `phase` (`upload-zip`): `zipping`, `zipped`, y `zip_kept` cuando el zip se conserva para la siguiente ejecución.
- `end` es siempre la última línea, también en una ejecución que falló o se canceló: su `summary`, y `error` si falló.

</details>

<details>
<summary><b>📋 Qué lista cada comando</b></summary>

Usa los IDs en los scripts: una subida nueva tarda hasta un minuto en aparecer en `ls`, `find` y las rutas, pero `rm`, `mv`, `rename`, `cp`, `share` y `download` aceptan su ID al momento (esperando unos segundos al servidor si hace falta).

Una carpeta y un archivo pueden tener el mismo ID, y un número solo se toma primero como carpeta. En los scripts, di cuál: `file:<id>` o `folder:<id>` solo nombra eso, donde se acepte ese tipo (un archivo o carpeta en `rm`, `mv`, `rename` y `share`; un archivo en `cp` y `download`; una carpeta en `unshare` y donde se pida una carpeta, como `ls` o un destino, y como primera parte de una ruta: `folder:12/a.txt`), como en `trash`, y falla si no existe, sin probar con nombres. Un enlace es `link:<id>` (`unshare`). Un archivo o carpeta llamado como `file:12` se sigue alcanzando por su ruta (`/file:12`); antes de la 2.5.0, `file:12` a secas era ese nombre.

- `ls`: las subcarpetas de la carpeta (`kind: "folder"`, con `files` y `size`, lo que contienen; `null` con `--folder-only`), y después sus archivos: `ids`, `name`, `path`, `folderid`, `size`, `date`, `added`. `date` es cuándo se hizo o creó el archivo (si no, cuándo se subió), `added` cuándo se añadió a la cuenta, como la "fecha añadida" de la web (renombrarlo o moverlo no la cambia; una copia se añade al hacerla). El resumen lleva `path`, `folders`, `files`, `bytes` y `total` (`bytes` y `total` de todos los que coinciden, antes de `--limit`). `ls -a`: todos los archivos bajo la carpeta. `--tree` es solo para personas.
- `find`: las carpetas, por ruta, y después los archivos, como en `ls` (las carpetas solo si no se da un filtro de archivos: un tamaño, una fecha, un tipo de archivo). El resumen lleva `query`, `folders`, `files`, `bytes` y `total` (los archivos que coinciden, antes de `--limit`). `--type` va por la extensión del archivo (las fotos incluyen HEIC, TIFF y los RAW de cámara; lo que no es foto, vídeo ni música es un documento); `--type folder` no va con un tamaño ni una fecha; `--after` cuenta desde el principio de una fecha (`2024`, `2024-06`, `2024-06-15`, UTC) y `--before` hasta su final.
- `du`: un elemento por carpeta mostrada (`kind: "folder"`, `ids`, `name`, `path`, `folderid`, `size` en bytes, los `files` y `folders` que contiene, y `depth`), de mayor a menor, cada una seguida de sus subcarpetas. El resumen lleva la `path` de la carpeta, `bytes`, `files`, `folders` (las que contiene), y `folder_limit`: `used` (`account` + `trash`) de `max`. `trash` es cuántas carpetas lista la papelera (`null` si no se pudo listar); pueden contener otras que también cuentan, así que `at_least` es `true` cuando hay alguna.
- `upload`, `upload-zip`: un elemento por archivo, igual para uno que para varios. `action` es `uploaded`, `updated` (con `replaced`, los IDs de la versión antigua, ya en la papelera), `skipped` (con `reason`), `conflict` (con `existing`: los `ids`, `size` y `modified` de la copia de la nube, y el `modified` local) o `failed` (con `error`). En `upload-zip`, `local` es el zip, y el resumen lleva `zip` (`local`, `size`, `kept`).
- `upload-dir`: como `upload`, con `rel` (la ruta dentro del directorio). `skipped` lleva `reason` `same`, `older` (con `--update`), `differs` (otro tamaño, dejado como está con `--on-conflict skip`) o `empty` (una imagen vacía, que no se envía). Un archivo que supera los límites de O2 Cloud es `failed`. Con `--dry-run`, lo que haría (`ids` va vacío para lo que aún no está, y `folderid` es `null` para una carpeta que aún no existe). Con `--delete`, cada archivo o carpeta mandado a la papelera es un elemento con `action` `deleted` (o `failed`), `name`, `path` (en la nube), `files` (cuántos archivos tenía) y `folders` (cuántas carpetas, ella incluida); el resumen añade `deleted`, `deleted_folders`, `delete_failed` y `delete_withheld` (por qué se retuvieron los borrados, si se retuvieron). El resumen lleva también `not_done` (archivos que quedaron al caducar la sesión: elementos `failed` con el código `session_expired`, no contados en `failed`), `beyond_limits` y `new_folders`; su `files` cuenta todos los archivos, también los que superan los límites. `resumed` es solo de una simulación: una ejecución real dice `uploaded` para un archivo que continuó. Un archivo que está más de una vez (sus partes, o con su nombre exacto, todas iguales) lleva `duplicates` (los IDs de las copias sobrantes) y `duplicates_trashed` cuando han ido a la papelera.
- `download`: el archivo, `action: "downloaded"`, con `local` (dónde se guardó).
- `download-dir`: un elemento por archivo: `action` `downloaded`, `updated` (`--update`), `skipped` (`reason: "same"`, ya estaba; `"older"`, la copia de la nube es más antigua que la de aquí; `"differs"`, otro tamaño sin fecha para comparar) o `failed` (un archivo local con ese nombre que no sobrescribe, o un error), `path`, `local`, `rel`, y `renamed: true` si su nombre local difiere del de la nube. Con `--label`, `path` es el sitio del propio archivo en la nube (`null` para uno aún sin listar). Un archivo al que no llegó, porque la ejecución se paró, es `failed` con el código `not_done`. Con `--dry-run`, lo que haría con lo que hay en el disco, `resumed` para una descarga cortada que continuaría. Con `--delete`, un elemento por archivo o carpeta local apartado (`action: "deleted"`, `local`, `rel`, `path: null`), y en el resumen `deleted`, `deleted_folders`, `delete_failed`, `delete_withheld` y `trash` (dónde han ido; también con `--update`, para las copias sustituidas).
- `labels`: un elemento por etiqueta: `kind: "label"`, `ids`, `name`, `label_kind` (`moment`, `place`, `person`, `album`), `origin` (el de O2 Cloud: `flashback`, `event`, `geolocalized`, `face`, `omh`, `shared_label`), `count`, `date`, `cover` (el ID de su foto de portada), `thumbnail` (la de su portada, o la de su primera foto) y `preview` (la misma, de unos 1440 px), `location` (`{"lat", "lon"}`, dónde se hizo esa foto, si tiene datos GPS; si no, `null`), `face` (de una persona: dónde está la cara en esa foto, `{"x", "y", "w", "h"}` en fracciones de la foto desde su esquina superior izquierda; si no, `null`) e `items` (los IDs de sus fotos y vídeos). `labels rename`, `merge`, `add`, `remove` y `cover` dan la etiqueta como queda tras el cambio en el `label` del resumen. `labels <etiqueta>`: sus archivos (`path` es `/nombre` para archivos sin carpeta, como las fotos de la app del móvil, y `null` solo para uno aún sin listar; `type` `picture` o `video`, `location`, `thumbnail` de unos 320 px y `preview` de unos 1440 px), con la etiqueta en el resumen.
- `media <tipo>`: sus archivos, con `type` (`picture`, `video`, `audio`, `file`), `location`, `thumbnail`, `preview`, `url` (abre o reproduce el archivo; firmada como las miniaturas) y, para la música, `duration` en segundos y las etiquetas de la canción: `title`, `artist`, `album`, `track` (un número) y `genre` (`null` donde el archivo no las tiene).
- `thumbnails`: un elemento por ID que existe, en el orden dado: `ids`, `type`, `thumbnail` (unos 320 px) y `preview` (unos 1440 px), `null` para archivos sin ellas (audio, documentos que no son PDF, y archivos que O2 guarda como archivos normales, como `.bmp` o `.3gp`). Un archivo subido hace unos segundos puede faltar mientras O2 lo procesa (un documento, unos 5–10 s); vuelve a pedirlo más tarde.
- Las URL de miniaturas y archivos (`thumbnail`, `preview`, `url`) van firmadas: se abren sin la sesión durante un tiempo (una petición sin `User-Agent` recibe un 403; los navegadores siempre lo envían). Trátalas como las propias fotos.
- `fix`: un elemento por archivo (o carpeta) con un problema: `local`, `problem` (`name`, `extension`, `mislabelled` o `damaged`), `action` (`found`, `fixed` con `--apply`, o `failed` con `error`). Un elemento `name` lleva `stored_as` (cómo lo guarda O2 Cloud) y `rename_to` (`null` si no quedaría nada), más `named_as` e `is` si su extensión también es errónea; uno `extension` lleva `named_as`, `is` y `rename_to`; los demás, `chunks`.
- `mkdir`: cada carpeta de la ruta, `action` `created` o `exists`.
- `cp`: la copia, `action: "copied"`, con `source_ids`.
- `mv`, `rename`: el archivo o carpeta donde está ahora, `action` `moved` o `renamed` (`skipped` si ya estaba así), con `from` (`path`, `name`).
- `rm`: cada objetivo, `action` `deleted` (a la papelera) o `failed` (con `target`, tal como se dio, `error`, y `kind: null`: no se sabe qué era).
- `share`: el enlace, `kind: "link"`, `ids` (lo que acepta `unshare`), `url`, `path`, `target_kind` y `target_ids`. `unshare`: cada enlace quitado. `shares`: un elemento por enlace: `ids`, `url` y `target_kind` (`folder` o `file`); el de una carpeta, `uses`, `folderid`, `path` y `name`; el de archivos, `count`, `created`, el `name` y el ID (`cover`) de su primer archivo, y `thumbnail`.
- `quota`: solo el resumen: `quota`, `used`, `free`, `trash` (`used` también lo cuenta), en bytes, `nolimit`, y `limits`, tal como los da O2 Cloud (`null` si no): `trash_expiry_minutes` (cuánto guarda las cosas la papelera), `folder_move_items` y `folder_delete_items` (el máximo de elementos que admite mover o borrar una carpeta) y `max_upload_mb`.
- `trash list` (o `trash`): un elemento por cosa en la papelera: `kind` (`folder`, `file`, o `unknown` para algo que esta versión no sabe tratar), `ids`, `name`, `type` (`null` para una carpeta), `size` (`null` para una carpeta), `deleted` (cuándo se mandó allí), `expires` (cuándo la borra O2 Cloud para siempre, `null` si no se sabe) y `origin`. El resumen lleva `folders`, `files`, `trash_size` (bytes, de `quota`: incluye lo que hay dentro de las carpetas, así que no es la suma de `size`), `trash_expiry_minutes` y `truncated` (`true` si el listado se cortó antes de tiempo). O2 Cloud no dice dónde estaba cada cosa.
- `trash restore`: cada uno, `restored` (con el nombre que tiene ahora, `o2t (1)` para una carpeta renombrada, `folderid` y `path`) o `failed`; el resumen lleva `verified` (la papelera se listó después para comprobarlo) y `warnings`. Un ID que no está en la papelera hace que no haga nada (código 3); si fallan algunos, código 6.
- `trash rm`: cada uno, `purged` o `failed`. `trash empty`: lo que sigue ahí después (`failed`); el resumen lleva `folders` y `files` (lo que listaba la papelera antes: lo que se mandó allí mientras tanto también se fue), `freed`, `trash_size`, `left`, `purged` (cuántos dejó el vaciado de O2 Cloud y se borraron uno a uno), `failed` y `verified`. Responder que no a la pregunta de cualquiera de los dos cancela (código 130).
- `status`: la cuenta: `logged_in`, `phone`, `since`, `session` (`active`, `expired` o `unknown`), `renews_silently`, `login` (`app` para el acceso que se renueva sin SMS, `web` si no); `storage` en el resumen (como en `quota`, o `null`). `login` y `logout` también dicen la cuenta.
- `capabilities`: en el resumen, `version`, `schema`, `formats`, `commands` y `features`.

</details>

## 🖥️ Iniciar sesión sin ventana de acceso

Normalmente `o2cloud login` abre una pequeña ventana para tu número de teléfono y el código SMS. En una máquina sin pantalla (un servidor, una sesión SSH), o donde esa ventana no pueda abrirse (`login` lo avisa), inicia sesión con las cookies de sesión de un navegador:

1. Inicia sesión en [cloud.o2online.es](https://cloud.o2online.es) en cualquier navegador.
2. Abre las herramientas de desarrollo (F12) → **Aplicación** (Chrome/Edge) o **Almacenamiento** (Firefox) → **Cookies** → `https://cloud.o2online.es`.
3. Copia los valores de las cookies `JSESSIONID` y `validationKey` (el navegador muestra la segunda con K mayúscula), y pásalos a `login`:

```bash
o2cloud login --jsessionid "<JSESSIONID>" --validationkey "<validationkey>"
```

Para que no queden en el historial de la shell, pásalos como variables de entorno:

```bash
export O2CLOUD_JSESSIONID="<JSESSIONID>" O2CLOUD_VALIDATIONKEY="<validationkey>"
o2cloud login
```

Las cookies se comprueban contra O2 Cloud antes de guardarlas. Trátalas como una contraseña: quien las tenga puede entrar en tu cuenta hasta que caduque la sesión. Como cualquier sesión, esta termina cuando no se usa durante un rato; después, copia cookies nuevas y vuelve a iniciar sesión.

**Un binario sin ventana de acceso** (las descargas `-headless`, o `--no-default-features`) solo inicia sesión así. O inicia sesión en un ordenador con ventana, mejor con [el acceso de la app](#-avanzado-mantener-la-sesión-sin-sms), con `O2CLOUD_KEYCHAIN=0` para que toda la sesión quede en su `auth.json` (no en el llavero), y copia ese archivo al mismo sitio en la otra máquina (`~/.config/o2cli/` en Linux): una sesión de la app se sigue renovando sola ahí.

## 🧪 Avanzado: mantener la sesión sin SMS

> [!WARNING]
> **Avanzado, bajo tu responsabilidad.** Esto inicia sesión con el flujo OAuth de la **app del móvil** en vez del de la web. Necesita el **client id y el client secret** OAuth de la app (el CLI **no** los incluye: los pones tú) y hace que el CLI se identifique ante Telefónica como la app oficial. Depende de un flujo no documentado que puede dejar de funcionar si Telefónica lo cambia o rota las credenciales. El `login` por defecto de arriba es el soportado. Tanto O2 Cloud como Movistar Cloud tienen este login (cada app tiene su propio client id/secret, endpoints de Telefónica y redirect; elige el servicio con `--service` antes de entrar).

<details>
<summary>Cómo usarlo</summary>

La ventaja: este login guarda un token de renovación, así que la sesión **se renueva sola sin un nuevo código SMS** (durante unos 60 días). Eso hace prácticas las tareas programadas y desatendidas.

```bash
export O2CLOUD_OAUTH_CLIENT_ID="<client-id>"
export O2CLOUD_OAUTH_CLIENT_SECRET="<client-secret>"
o2cloud login
```

Sigues introduciendo tu número y el código SMS una vez en la ventana de acceso. Después, cuando la sesión caduca, el siguiente comando la renueva sin decir nada:

```console
$ o2cloud ls
→ Session expired, trying silent re-login...
✓ Session refreshed silently
📁 /
...
```

El client id y el secret se guardan con la sesión (el secret en el llavero del sistema, o en `auth.json`, que solo puedes leer tú; `logout` los borra), así que si alguna vez falla una renovación, la ventana de acceso que se abre usa este mismo login y la sesión sigue renovándose sola. `o2cloud login` también, hasta que hagas `logout`. `o2cloud status` muestra si tu sesión se renueva sola. Mantén el client secret fuera del repositorio y del historial de la shell: usa las variables de entorno en vez de las opciones `--oauth-client-id` / `--oauth-client-secret`, y no lo subas nunca a git.

</details>

## 🐞 Reportar un problema

Si algo va mal, ejecuta

```sh
o2cloud debug-report
```

y adjunta el `o2cloud-report-….zip` que genera a una [issue](https://github.com/danielperez9430/o2cloud-cli/issues). Lleva la versión, tu sistema, tu configuración (nunca las claves de sesión) y los logs de las 3 últimas ejecuciones, con cada nombre de archivo y carpeta sustituido por otro que conserva lo que necesitan los fallos de nombres (extensión, longitud, tildes, puntos finales). No se envía nada a ningún sitio; revísalo antes de adjuntarlo. `--stdout` lo muestra en pantalla, e `--include-names` conserva los nombres.

<details>
<summary>Logs, <code>--debug</code> y lo que nunca aparece en ellos</summary>

Cada error termina con el ID de la ejecución (`… [run 3fa9c1d2]`), que identifica su log. Cada ejecución guarda un pequeño log en la carpeta de caché (`~/Library/Caches/o2cli/logs` en macOS, `~/.cache/o2cli/logs` en Linux, `%LOCALAPPDATA%\o2cli\logs` en Windows): las 10 últimas ejecuciones de comandos que cambian o transfieren algo (`ls`, `find`, `status` y similares no guardan ninguno), de 5 MB como mucho cada una (50 MB con `--debug`; pasado eso, solo avisos y errores), y `o2cloud logout` las borra. `O2CLOUD_LOG_FILE=0` lo desactiva.

Las transferencias largas muestran una barra de progreso (archivos, bytes, velocidad, tiempo restante); `-v` añade una línea por archivo, y `-q` solo muestra avisos y errores. `upload-dir --update` (y `--delete`) siempre lista lo que ha cambiado: `+ ruta` para un archivo subido, `↻ ruta` para uno actualizado, `🗑 ruta` para uno enviado a la papelera; los que ya estaban no se listan (`-v` los añade, con `=`). En la primera subida con `--update` de una carpeta grande es una línea por archivo; `-q` las oculta. Sin `--update` esas líneas salen con `-v` (un archivo reemplazado siempre se lista). `--dry-run` lista lo que haría: `+`, `↻`, `…` para reanudar, `−` para la papelera. Para ver qué hace un comando paso a paso (cada petición, los reintentos, y por qué cada archivo se sube, se salta o se deja como está), añade `--debug`: lo muestra en stderr y lo guarda entero en el log de la ejecución. `O2CLOUD_LOG=debug` hace lo mismo para apps y scripts, y `O2CLOUD_TRACE=1` muestra solo las peticiones. Las claves de sesión, los tokens y los enlaces de descarga firmados nunca aparecen, ni en pantalla ni en los logs; tampoco tu número de teléfono en logs, informes o mensajes de error (`status` y `login` lo muestran, porque para eso están).

</details>

<details>
<summary>⚙️ <code>config.toml</code> y varias cuentas con <code>--profile</code></summary>

Las opciones que siempre das pueden ir en `config.toml`, junto a la sesión (`~/Library/Application Support/o2cli/` en macOS, `~/.config/o2cli/` en Linux, `%APPDATA%\o2cli\` en Windows):

```toml
jobs = 6                 # -j, para subidas y descargas (de 1 a 8)
bwlimit = "10M"          # --bwlimit
on_conflict = "skip"     # --on-conflict: ask, skip, overwrite, fail, duplicate

[profiles.trabajo]       # con --profile trabajo
bwlimit = "2M"
```

Una opción en la línea de comandos gana a la del perfil, y la del perfil a las de arriba. Una clave que no conoce, o un valor fuera de rango, para la ejecución (código 2) y dice cuál.

`--profile <nombre>` (o `O2CLOUD_PROFILE=<nombre>`) usa otra cuenta: su propia sesión (inicia sesión con `o2cloud --profile trabajo login`), su propia caché y sus opciones de `[profiles.<nombre>]`; `logout` con él deja las demás. Un nombre lleva letras, dígitos, `-` y `_`. `o2cloud status` dice qué perfil es.

</details>

<details>
<summary>🧪 Movistar Cloud (experimental)</summary>

Movistar Cloud (`micloud.movistar.es`) es la misma plataforma que O2 Cloud en sus propios servidores, con sus propias cuentas. `--service movistar` (o `O2CLOUD_SERVICE=movistar`, o `service = "movistar"` en `config.toml`) la usa:

```sh
o2cloud --service movistar login     # la página de inicio de sesión de Movistar, en la ventana
o2cloud ls                           # después, el servicio de la sesión
```

Sin `--service`, se usa el servicio para el que se hizo la sesión (O2 Cloud antes de iniciar sesión), así que tras iniciar sesión no hace falta nada más. Una sesión nunca se envía al otro servicio: si no coinciden, se te pide que inicies sesión. Cada servicio tiene su propia caché. `o2cloud faces` también funciona ahí.

Solo si usas las dos cuentas en el mismo ordenador, dale a una un perfil para que cada una guarde su sesión y no tengas que iniciar sesión cada vez que cambies:

```toml
[profiles.movistar]
service = "movistar"
```

y `o2cloud --profile movistar login`. El inicio de sesión de la app móvil (`--oauth-client-id`) vale también para Movistar Cloud, con el client id y el secret de la app de Movistar (ver [mantener la sesión sin SMS](#-avanzado-mantener-la-sesión-sin-sms)); su página de login carga con una cuenta real de Movistar, y el canje completo del token solo está probado con O2 por ahora. Probado con una cuenta real de Movistar Cloud: la ventana de inicio de sesión con su página, subidas, descargas, mover, enlaces, la papelera y `faces`. Si lo usas, cuéntanos en una issue cómo va.

</details>

## ⚙️ Cómo funciona

O2 Cloud funciona sobre **Synchronoss OneMediaHub**. `o2cloud` habla con la misma API que la web de O2 Cloud y, por defecto, inicia sesión igual: el login OAuth2 / OpenID Connect de Telefónica, con el PKCE gestionado por el servidor de O2 Cloud, así que el login por defecto no necesita ningún client secret. Escribes tu número y el código SMS en la ventana de acceso, nunca en la terminal.

<details>
<summary>Dónde guarda la sesión y la lista de archivos, y velocidad en cuentas grandes</summary>

Los secretos de la sesión se guardan en el llavero del sistema (Llavero de macOS, Administrador de credenciales de Windows, el Secret Service en Linux) y el resto en `auth.json`; donde no hay llavero (un NAS, un servidor, `O2CLOUD_KEYCHAIN=0`, un binario `--no-default-features`), todo en `auth.json`, que solo puedes leer tú. Una sesión de 1.x pasa sola al llavero en la primera ejecución, y `o2cloud status` dice dónde está. `O2CLOUD_KEYCHAIN=0` la deja en `auth.json` (y devuelve ahí una que esté en el llavero): úsalo para tareas sin escritorio (cron por SSH) en un ordenador donde también usas `o2cloud` tú, porque puede que no puedan abrir el llavero. La caché de la lista de archivos de la cuenta (nombres, tamaños, fechas y carpetas) está en `media-cache.json` (su estado) y `media-list.json` (los archivos):

| Sistema | Sesión | Caché de la lista de archivos |
|---|---|---|
| macOS | `~/Library/Application Support/o2cli/auth.json` | `~/Library/Caches/o2cli/media-cache.json`, `media-list.json` |
| Linux | `~/.config/o2cli/auth.json` | `~/.cache/o2cli/media-cache.json`, `media-list.json` |
| Windows | `%APPDATA%\o2cli\auth.json` | `%LOCALAPPDATA%\o2cli\media-cache.json`, `media-list.json` |

En macOS y Linux estos archivos solo los puede leer tu usuario (`0600`). `o2cloud logout` los borra.

**Velocidad en cuentas grandes:** listar todos los archivos cuesta una petición por cada 1.000 archivos, así que los comandos lo evitan cuando pueden. Un archivo o carpeta indicado por ID o ruta (`/docs/a.txt`) se busca por sí solo, y solo un nombre suelto (`a.txt`), `ls`, `upload-dir` y `rm` de una carpeta listan la cuenta entera. `ls --folder-only` lista solo la carpeta, sin los totales de sus subcarpetas; en la raíz deja fuera las fotos y vídeos que subió la app del móvil, que no tienen carpeta (`ls --no-folder` los lista). Esos comandos guardan la lista de archivos en la caché de arriba y, a partir de la primera vez, solo preguntan al servidor qué ha cambiado desde entonces (dos peticiones en total para un `ls`), y solo escriben la caché cuando algo ha cambiado; la cuenta entera se vuelve a listar una vez por semana, o cuando la caché no se puede poner al día. Con `O2CLOUD_CACHE=0` se lista siempre todo y no se toca la caché. Las peticiones que solo leen (listados, el registro de cambios) se reintentan durante unos 30 s ante un error del servidor, porque O2 Cloud tiene cortes breves, hasta 3 veces cuando la conexión se corta antes de la respuesta (un cambio de Wi-Fi), y una vez cuando no se puede conectar; una petición que cambia algo no se reenvía, porque puede haber llegado. Con `O2CLOUD_TRACE=1` ves cada petición que envía un comando (método, ruta, estado y tiempo; nunca las claves de sesión) y cuántas fueron.

</details>

## 🤝 Hecho con o2cloud-cli

Proyectos de la comunidad que usan o2cloud-cli:

- **[Cúmulo](https://github.com/dcarnicer/o2cloud-app)** (antes o2cloud-app), de [dcarnicer](https://github.com/dcarnicer): un cliente de escritorio no oficial para O2 Cloud, hecho con Tauri sobre este CLI. Tiene vistas de carpetas con miniaturas y vista previa, descarga de carpetas enteras y música por álbum.

¿Estás haciendo algo con él? La salida JSON ([docs/SCHEMA.md](docs/SCHEMA.md)) y los códigos de salida (mira [Para scripts y apps](#-para-scripts-y-apps)) están pensados para apps. Abre una issue o una pull request para que aparezca aquí.

## 📄 Licencia

[MIT](./LICENSE)
