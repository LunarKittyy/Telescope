<!-- covers: rust/crates/setup/src rust/crates/outputs/src/linux_setup.rs rust/crates/link/src/pairing.rs rust/crates/shell/src/plugins installer; checked: 6beabcc61 -->
<p align="center"><img src="docs/assets/banner.png" alt="Telescope, un estudio de cámara para Linux y Windows. La app de escritorio usa un teléfono como cámara web, con su imagen en el centro y los lentes, el ISO y la obturación a la derecha." width="720"></p>

<p align="center"><a href="README.md">English</a> · Español · <a href="README.ru.md">Русский</a></p>

<p align="center">
  <a href="../../releases/latest"><img src="https://img.shields.io/endpoint?url=https://telescope.webcam/release.json" alt="Versión"></a>
  <a href="../../releases"><img src="https://img.shields.io/endpoint?url=https://telescope.webcam/downloads.json" alt="Descargas"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-AGPL--3.0-orange" alt="Licencia"></a>
  <a href="https://ko-fi.com/lunarkittyy"><img src="https://img.shields.io/badge/Ko--fi-support-FF5E5B?logo=ko-fi&logoColor=white" alt="Ko-fi"></a>
</p>

<p align="center">Conecta tu teléfono o cualquier otra cámara y, mientras está en vivo, ajusta el color, encuadra la toma y ponle efectos.<br>Usa el resultado como cámara web o fuente de video en Discord, Zoom, OBS y otras apps.</p>

<p align="center">
  <a href="https://github.com/LunarKittyy/Telescope/releases/latest/download/TelescopeSetup.exe"><img src="docs/assets/download-windows.svg" alt="Descargar para Windows" height="56"></a>
  <a href="https://github.com/LunarKittyy/Telescope/releases/latest/download/Telescope-x86_64.AppImage"><img src="docs/assets/download-linux.svg" alt="Descargar para Linux" height="56"></a>
  <a href="https://github.com/LunarKittyy/Telescope/releases/latest/download/Telescope.apk"><img src="docs/assets/download-android.svg" alt="Descargar para Android" height="56"></a>
</p>
<details>

<summary>O instálalo en Linux con un solo comando:</summary>

```bash
curl -fsSL https://raw.githubusercontent.com/LunarKittyy/Telescope/master/tools/install.sh | bash
```

</details>


## Todo listo en unos dos minutos

<p align="center"><img src="site/media/setup.avif" alt="La lista de pasos de la app de escritorio, el teléfono escaneando el código de vinculación y una videollamada eligiendo Telescope como cámara" width="800"></p>

Estos pasos son para un teléfono Android. También hay guías [para iPhone](https://telescope.webcam/guides/iphone-webcam/), [para cámaras web, capturadoras y cámaras DSLR](https://telescope.webcam/guides/webcam-capture-card-dslr/) y [para usar una tablet o una laptop vieja como cámara](https://telescope.webcam/guides/laptop-tablet-webcam/).

1. **Descarga la app de escritorio.**
   - **Windows:** ejecuta `TelescopeSetup.exe`. Todavía no está firmado. Cuando aparezca **Windows protegió su PC**, haz clic en **Más información** y luego en **Ejecutar de todas formas**. ([Guía para Windows](https://telescope.webcam/guides/phone-webcam-windows/))
   - **Linux:** instala `v4l2loopback` desde tu distribución para tener la cámara virtual. Luego permite que `Telescope-x86_64.AppImage` se ejecute como programa (en sus Propiedades o con `chmod +x`) y ábrelo. (La [guía para Linux](https://telescope.webcam/guides/phone-webcam-linux/) trae los comandos de tu distribución)
2. **Sigue la lista de pasos con la que se abre.** Escanea el primer código con la cámara del teléfono para descargar la app y luego el segundo desde la propia app para vincularlos. Android te pide permitir las instalaciones desde el navegador. Si Play Protect te avisa, toca **Más detalles** y luego **Instalar de todas formas**. ([Más sobre la app de Android](https://telescope.webcam/download/#android)) La cámara virtual se configura por el camino. Windows pide permiso una vez y Linux te pide la contraseña cuando transmites por primera vez.
3. **Haz clic en Iniciar transmisión y elige Telescope como cámara** en Discord, Zoom, OBS u otra app. Si la app ya estaba abierta, ciérrala y vuelve a abrirla. ([¿No aparece en la lista?](https://telescope.webcam/troubleshooting/not-in-camera-list/))

## Más que una cámara web

Usa hasta nueve cámaras a la vez, cuatro como cámaras web aparte o todas en una sola imagen. Las cámaras IP también sirven. Cambia entre [los lentes que tu teléfono comparte con otras apps](https://telescope.webcam/troubleshooting/missing-lenses-and-controls/) y ajusta la exposición, el enfoque y el zoom desde la computadora o desde la Vista previa del teléfono. Si tu teléfono graba a 120 fps pero a las apps solo les da 30, el **Modo turbo** puede desbloquear las velocidades más altas. El micrófono del teléfono también puede ser tu micrófono, por USB o Wi-Fi, igual que la imagen.

<table>
  <tr>
    <td width="33%" valign="top"><img src="site/media/pro.avif" alt="ISO, obturación, enfoque y balance de blancos ajustados a mano desde la app de escritorio"><br><b>Controles Pro</b><br>Ajusta a mano el ISO, la obturación, el enfoque y el balance de blancos.</td>
    <td width="33%" valign="top"><img src="site/media/framing.avif" alt="El encuadre automático acercándose a una polilla de peluche"><br><b>Encuadre automático</b><br>Hace zoom y mueve la imagen para que no te salgas del cuadro.</td>
    <td width="33%" valign="top"><img src="site/media/chroma.avif" alt="Un fondo de papel cambiado por la imagen de un planeta"><br><b>Fondo y Chroma key</b><br>Desenfoca la habitación o cámbiala por otra cosa, con o sin pantalla verde.</td>
  </tr>
  <tr>
    <td valign="top"><img src="site/media/one-picture.avif" alt="Una polilla de peluche y una hoja escrita a mano combinadas en una sola imagen"><br><b>Varias cámaras en una imagen</b><br>Ponlas una al lado de otra, en una cuadrícula o con tu propio diseño.</td>
    <td valign="top"><img src="site/media/grading.avif" alt="Ruedas de color que vuelven más cálidas o más frías partes de la imagen de la cámara"><br><b>Gradación de color</b><br>Dale tu estilo con ruedas de color, curvas y LUT.</td>
    <td valign="top"><img src="site/media/fun.avif" alt="Efectos retro como VHS y Game Boy en la imagen de la cámara"><br><b>Paquete de diversión</b><br>Agrega clones, una capa de invisibilidad, VHS y mucho más.</td>
  </tr>
</table>

La mayoría son complementos que activas cuando los quieres, igual que el [Modo escritorio y documentos](https://telescope.webcam/reference/framing/#desk-and-document-mode), el [Desenfoque de privacidad](https://telescope.webcam/reference/framing/#privacy-blur), la [Etiqueta de nombre](https://telescope.webcam/reference/effects/#name-tag), el [Teleprompter](https://telescope.webcam/reference/effects/#teleprompter) y otros. También puedes [instalar complementos hechos por otras personas](https://telescope.webcam/reference/plugins/#installing-a-plugin-someone-made).

En [telescope.webcam](https://telescope.webcam) hay [guías](https://telescope.webcam/guides/), [solución de problemas](https://telescope.webcam/troubleshooting/), una [referencia](https://telescope.webcam/reference/) de cada ajuste y [una comparación](https://telescope.webcam/compare/) con DroidCam, Iriun y Camo. El sitio está en inglés.

## Preguntas frecuentes

<details>
<summary><b>¿De verdad es gratis?</b></summary>

Sí. Todas las funciones y todas las resoluciones, sin marcas de agua ni anuncios. Si aun así quieres aportar algo, ahí está [Ko-fi](https://ko-fi.com/lunarkittyy).
</details>

<details>
<summary><b>¿Mi video pasa por el servidor de alguien?</b></summary>

No. Va directo del teléfono a tu computadora, por USB o por tu propia red, cifrado con TLS. No necesita cuenta ni nube. Úsalo solo en una red de confianza o activa **`Solo local - USB`** en la app de Android. En [Privacidad](https://telescope.webcam/reference/privacy/) está la lista de cosas para las que las apps se conectan a Internet.
</details>

<details>
<summary><b>¿Funciona con Discord / Zoom / Teams / OBS / mi navegador?</b></summary>

Sí, si puede usar una cámara web. Telescope aparece ahí como una cámara normal y la eliges como cualquier otra. La excepción es Chrome en Linux, [que no la muestra](https://telescope.webcam/troubleshooting/not-in-camera-list/). En ese caso usa Firefox o la app de escritorio del servicio de llamadas.
</details>

<details>
<summary><b>Tengo un iPhone o una Mac.</b></summary>

La app del teléfono es solo para Android. En un iPhone, usa [la app gratuita LensLink o una página en el navegador](https://telescope.webcam/guides/iphone-webcam/).

La app de escritorio para macOS es una alfa muy temprana y todavía está en desarrollo. No hay descarga y las demás apps aún no pueden usarla como cámara ([cómo ejecutarla desde el código](docs/development/building.md#macos)). Si programas o te gusta trastear y tienes una Mac, puedes [trabajar en ella conmigo](https://telescope.webcam/help-out/#mac).
</details>

<details>
<summary><b>¿Funcionará en mi teléfono?</b></summary>

Necesita Android 8 o posterior. Los lentes y controles que tengas dependen de lo que el teléfono comparta con otras apps. En [Teléfonos probados](https://telescope.webcam/reference/tested-phones/) está lo que ya se ha probado. ¿Probaste uno que no está ahí? [Cuéntame cómo te fue](https://github.com/LunarKittyy/Telescope/discussions/new?category=device-compatibility).
</details>

<details>
<summary><b>¿Está hecho con IA?</b></summary>

Sí, uso agentes de IA para una gran parte del proyecto. El código es generado, pero qué hace Telescope y cómo debe comportarse es diseño mío. Las pruebas en hardware real también las hago casi siempre yo (aparte de las pruebas automatizadas).
</details>

¿Te atoraste o tienes una idea? Pregunta en [Discussions](../../discussions). ¿Encontraste un error? Abre un [issue](https://github.com/LunarKittyy/Telescope/issues/new?template=bug.yml) con el informe que te da **Copiar diagnóstico**. La [solución de problemas](https://telescope.webcam/troubleshooting/) cubre los más comunes.

## Cómo ayudar

Los reportes sobre dispositivos, los reportes de errores con su informe de diagnóstico y las pull requests son bienvenidos. En [CONTRIBUTING.md](CONTRIBUTING.md) están los detalles y en [la documentación](docs/README.md) se explica cómo está hecho.

Y si te gusta Telescope, te agradecería una estrella. Es gratis y ayuda a que otras personas lo encuentren.

Telescope se distribuye bajo la [GNU Affero General Public License v3.0](LICENSE). El nombre, el logo y las ilustraciones no entran en esa licencia, consulta [BRANDING.md](BRANDING.md). En [Licencias](https://telescope.webcam/licences/) se explica qué significa eso para ti y se listan los componentes de terceros que usa.

<a href="https://www.star-history.com/?repos=LunarKittyy%2FTelescope&type=date&releases=&legend=top-left">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=LunarKittyy/Telescope&type=date&theme=dark&releases=&legend=top-left" />
    <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=LunarKittyy/Telescope&type=date&releases=&legend=top-left" />
    <img alt="Gráfico del historial de estrellas" src="https://api.star-history.com/chart?repos=LunarKittyy/Telescope&type=date&releases=&legend=top-left" />
  </picture>
</a>
