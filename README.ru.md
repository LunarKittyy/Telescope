<!-- covers: rust/crates/setup/src rust/crates/outputs/src/linux_setup.rs rust/crates/link/src/pairing.rs rust/crates/shell/src/plugins installer; checked: 6beabcc61 -->
<p align="center"><img src="docs/assets/banner.png" alt="Telescope, студия для камер на Linux и Windows. Приложение на компьютере использует телефон как веб-камеру: картинка в центре, справа объективы, ISO и выдержка." width="720"></p>

<p align="center"><a href="README.md">English</a> · <a href="README.es.md">Español</a> · Русский</p>

<p align="center">
  <a href="../../releases/latest"><img src="https://img.shields.io/endpoint?url=https://telescope.webcam/release.json" alt="Версия"></a>
  <a href="../../releases"><img src="https://img.shields.io/endpoint?url=https://telescope.webcam/downloads.json" alt="Скачивания"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-AGPL--3.0-orange" alt="Лицензия"></a>
  <a href="https://ko-fi.com/lunarkittyy"><img src="https://img.shields.io/badge/Ko--fi-support-FF5E5B?logo=ko-fi&logoColor=white" alt="Ko-fi"></a>
</p>

<p align="center">Подключи телефон или любую другую камеру и прямо во время трансляции настраивай цвет, выстраивай кадр и добавляй эффекты.<br>Результат можно использовать как веб-камеру или источник видео в Discord, Zoom, OBS и других приложениях.</p>

<p align="center">
  <a href="https://github.com/LunarKittyy/Telescope/releases/latest/download/TelescopeSetup.exe"><img src="docs/assets/download-windows.svg" alt="Скачать для Windows" height="56"></a>
  <a href="https://github.com/LunarKittyy/Telescope/releases/latest/download/Telescope-x86_64.AppImage"><img src="docs/assets/download-linux.svg" alt="Скачать для Linux" height="56"></a>
  <a href="https://github.com/LunarKittyy/Telescope/releases/latest/download/Telescope.apk"><img src="docs/assets/download-android.svg" alt="Скачать для Android" height="56"></a>
</p>
<details>

<summary>Или установи в Linux одной командой:</summary>

```bash
curl -fsSL https://raw.githubusercontent.com/LunarKittyy/Telescope/master/tools/install.sh | bash
```

</details>


## Всё заработает минуты за две

<p align="center"><img src="site/media/setup.avif" alt="Список шагов в приложении на компьютере, телефон сканирует код подключения, а в видеозвонке выбирают камеру Telescope" width="800"></p>

Эти шаги для телефона на Android. Есть и отдельные инструкции: [для iPhone](https://telescope.webcam/guides/iphone-webcam/), [для веб-камер, карт захвата и зеркалок](https://telescope.webcam/guides/webcam-capture-card-dslr/) и [для старого планшета или ноутбука в роли камеры](https://telescope.webcam/guides/laptop-tablet-webcam/).

1. **Скачай приложение для компьютера.**
   - **Windows:** запусти `TelescopeSetup.exe`. Установщик пока без подписи. Когда появится окно **Система Windows защитила ваш компьютер**, нажми **Подробнее**, а затем **Выполнить в любом случае**. ([Инструкция для Windows](https://telescope.webcam/guides/phone-webcam-windows/))
   - **Linux:** установи `v4l2loopback` из своего дистрибутива, он нужен для виртуальной камеры. Потом разреши запускать `Telescope-x86_64.AppImage` как программу (в свойствах файла или через `chmod +x`) и открой его. (В [инструкции для Linux](https://telescope.webcam/guides/phone-webcam-linux/) есть команды для твоего дистрибутива)
2. **Пройди по списку шагов, с которого начинается приложение.** Отсканируй первый код камерой телефона, чтобы скачать приложение, а второй уже из самого приложения, чтобы подключить телефон. Android попросит разрешить установку из браузера. Если Play Protect выдаст предупреждение, нажми **Подробнее**, а затем **Всё равно установить**. ([Подробнее о приложении для Android](https://telescope.webcam/download/#android)) Виртуальная камера настраивается по ходу дела. Windows один раз спросит разрешение, а Linux попросит пароль при первом запуске трансляции.
3. **Нажми «Начать трансляцию» и выбери камеру Telescope** в Discord, Zoom, OBS или другом приложении. Если оно уже было запущено, закрой его и открой снова. ([Нет в списке?](https://telescope.webcam/troubleshooting/not-in-camera-list/))

## Не только веб-камера

Можно запустить до девяти камер сразу: четыре как отдельные веб-камеры или все в одной картинке. IP-камеры тоже подходят. Переключайся между [объективами, которые телефон отдаёт другим приложениям](https://telescope.webcam/troubleshooting/missing-lenses-and-controls/), и меняй экспозицию, фокус и зум с компьютера или из предпросмотра на телефоне. Если телефон снимает 120 кадров в секунду, а приложениям даёт только 30, **Разгон** может открыть более высокие частоты. Микрофон телефона тоже может стать твоим микрофоном, по USB или Wi-Fi, как и картинка.

<table>
  <tr>
    <td width="33%" valign="top"><img src="site/media/pro.avif" alt="ISO, выдержка, фокус и баланс белого выставлены вручную из приложения на компьютере"><br><b>Профессиональные настройки</b><br>Выставляй ISO, выдержку, фокус и баланс белого вручную.</td>
    <td width="33%" valign="top"><img src="site/media/framing.avif" alt="Автокадрирование приближает плюшевого мотылька"><br><b>Автокадрирование</b><br>Само приближает и сдвигает картинку, чтобы ты не выпадал из кадра.</td>
    <td width="33%" valign="top"><img src="site/media/chroma.avif" alt="Вместо бумажного фона подставлена картинка с планетой"><br><b>Фон и хромакей</b><br>Размой комнату или замени её, с зелёным экраном или без.</td>
  </tr>
  <tr>
    <td valign="top"><img src="site/media/one-picture.avif" alt="Плюшевый мотылёк и исписанный от руки лист в одной картинке"><br><b>Несколько камер в одной картинке</b><br>Расставь их рядом, сеткой или в своей раскладке.</td>
    <td valign="top"><img src="site/media/grading.avif" alt="Цветовые круги делают части картинки с камеры теплее и холоднее"><br><b>Цветокоррекция</b><br>Настрой картинку под себя цветовыми кругами, кривыми и LUT.</td>
    <td valign="top"><img src="site/media/fun.avif" alt="Ретроэффекты вроде VHS и Game Boy на картинке с камеры"><br><b>Набор развлечений</b><br>Клоны, мантия-невидимка, VHS и ещё куча всего.</td>
  </tr>
</table>

Почти всё это плагины, которые включаешь, когда захочется. Среди них также [Режим документов и съемки стола](https://telescope.webcam/reference/framing/#desk-and-document-mode), [Размытие для приватности](https://telescope.webcam/reference/framing/#privacy-blur), [Плашка с именем](https://telescope.webcam/reference/effects/#name-tag), [Телесуфлер](https://telescope.webcam/reference/effects/#teleprompter) и другие. А ещё можно [ставить плагины, сделанные другими людьми](https://telescope.webcam/reference/plugins/#installing-a-plugin-someone-made).

На [telescope.webcam](https://telescope.webcam) есть [инструкции](https://telescope.webcam/guides/), [решение проблем](https://telescope.webcam/troubleshooting/), [справочник](https://telescope.webcam/reference/) по всем настройкам и [сравнение](https://telescope.webcam/compare/) с DroidCam, Iriun и Camo. Сайт на английском.

## Частые вопросы

<details>
<summary><b>Это правда бесплатно?</b></summary>

Да. Все функции и любое разрешение, без водяных знаков и рекламы. Если всё равно хочется поддержать, есть [Ko-fi](https://ko-fi.com/lunarkittyy).
</details>

<details>
<summary><b>Моё видео идёт через чей-то сервер?</b></summary>

Нет. Оно идёт прямо с телефона на твой компьютер, по USB или по твоей собственной сети, и шифруется по TLS. Ни аккаунт, ни облако не нужны. Пользуйся этим только в сети, которой доверяешь, или включи **`Только локально - USB`** в приложении на Android. В разделе [«Приватность»](https://telescope.webcam/reference/privacy/) перечислено, зачем приложения выходят в интернет.
</details>

<details>
<summary><b>Будет работать с Discord / Zoom / Teams / OBS / моим браузером?</b></summary>

Да, если там можно пользоваться веб-камерой. Telescope виден как обычная камера, и выбирается она так же, как любая другая. Не показывает его только [Chrome на Linux](https://telescope.webcam/troubleshooting/not-in-camera-list/). Там используй Firefox или приложение сервиса звонков для компьютера.
</details>

<details>
<summary><b>У меня iPhone или Mac.</b></summary>

Приложение для телефона есть только под Android. На iPhone используй [бесплатное приложение LensLink или страницу в браузере](https://telescope.webcam/guides/iphone-webcam/).

Приложение для компьютера на macOS пока в очень ранней альфе и ещё не готово. Скачать его нельзя, и другие приложения пока не могут использовать его как камеру ([как запустить из исходников](docs/development/building.md#macos)). Если ты программируешь или любишь поковыряться и у тебя есть Mac, можешь [заняться им вместе со мной](https://telescope.webcam/help-out/#mac).
</details>

<details>
<summary><b>А на моём телефоне заработает?</b></summary>

Нужен Android 8 или новее. Какие объективы и настройки будут доступны, зависит от того, чем телефон делится с другими приложениями. Что уже пробовали, смотри в списке [проверенных телефонов](https://telescope.webcam/reference/tested-phones/). Есть опыт с телефоном, которого там нет? [Расскажи мне, как всё прошло](https://github.com/LunarKittyy/Telescope/discussions/new?category=device-compatibility).
</details>

<details>
<summary><b>Это сделано с помощью ИИ?</b></summary>

Да, в большой части проекта мне помогают ИИ-агенты. Код генерируется, но что делает Telescope и как он должен себя вести, придумываю я. Проверка на настоящем железе тоже в основном на мне (не считая автоматических тестов).
</details>

Что-то не получается или есть идея? Спрашивай в [Discussions](../../discussions). Нашлась ошибка? Создай [issue](https://github.com/LunarKittyy/Telescope/issues/new?template=bug.yml) и приложи отчёт, который даёт кнопка **Скопировать диагностику**. Частые проблемы разобраны в разделе [«Решение проблем»](https://telescope.webcam/troubleshooting/).

## Как помочь

Рассказы о твоих устройствах, сообщения об ошибках с отчётом диагностики и пул-реквесты всегда кстати. Подробности в [CONTRIBUTING.md](CONTRIBUTING.md), а в [документации](docs/README.md) объясняется, как всё устроено.

А если Telescope тебе нравится, поставь звёздочку, мне будет приятно. Это бесплатно и помогает другим людям его найти.

Telescope распространяется по лицензии [GNU Affero General Public License v3.0](LICENSE). Название, логотип и графика под неё не попадают, смотри [BRANDING.md](BRANDING.md). В разделе [«Лицензии»](https://telescope.webcam/licences/) объясняется, что это значит для тебя, и перечислены сторонние компоненты, которые используются в проекте.

<a href="https://www.star-history.com/?repos=LunarKittyy%2FTelescope&type=date&releases=&legend=top-left">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=LunarKittyy/Telescope&type=date&theme=dark&releases=&legend=top-left" />
    <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=LunarKittyy/Telescope&type=date&releases=&legend=top-left" />
    <img alt="График звёзд проекта" src="https://api.star-history.com/chart?repos=LunarKittyy/Telescope&type=date&releases=&legend=top-left" />
  </picture>
</a>
