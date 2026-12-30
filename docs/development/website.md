<!-- covers: site/zola.toml site/templates site/static/js site/static/css tools/site.py .github/workflows/site.yml; checked: 68d0870fd -->
# Website

[telescope.webcam](https://telescope.webcam) is built with [Zola](https://www.getzola.org). The pages are Markdown in `site-docs/`. The templates, styles, scripts and pictures are in `site/`.

## Previewing it

You need Python 3.11 or newer. The first run downloads the right version of Zola into `site/.zola`.

```bash
python3 tools/site.py serve
```

Open <http://127.0.0.1:1111>. The page reloads when you save a file.

```bash
python3 tools/site.py check
```

This builds the site into `site/public` and checks it. It finds links and anchors that lead nowhere, missing files, anything loaded from another website except the visit counter, pictures without alt text and old addresses that stopped working. Pull requests run it too.

## Kinds of page

| Kind | Where | What it's for |
|---|---|---|
| Guide | `site-docs/guides/` | Takes someone from start to finish, usually in numbered steps. Look at `site-docs/guides/phone-webcam-linux.md` |
| Troubleshooting | `site-docs/troubleshooting/` | One problem, named after what people see. The fix that helps most people comes first. Look at `site-docs/troubleshooting/not-in-camera-list.md` |
| Reference | `site-docs/reference/` | What each setting does, without steps. Look at `site-docs/reference/camera.md` |
| Comparison | `site-docs/compare/` | A wide table and the reasons behind it |
| Single page | `site-docs/`, with `template = "single.html"` | A page outside the sections, like the downloads. Under `[extra]` it only needs `nav`, `h1`, `lede`, `covers` and `checked` |
| Redirect | anywhere, with `template = "moved.html"` | Holds the address of a page that isn't written yet and sends people to the doc on GitHub |
| Home and "page not found" | `site/templates/index.html` and `site/templates/404.html` | These two are written as HTML |

## Adding a page

If the page has a redirect, replace that file under the same name, with the same `{#names}` on its headings. Other pages already link to them.

Every page starts with this:

```toml
+++
title = "Pairing fails: Telescope"
description = "What to do when the phone and computer won't pair."
weight = 2

[extra]
nav = "Pairing fails"
group = "Getting started"
hint = "The phone can't reach the computer"
h1 = "Pairing fails"
lede = "The sentence under the heading."
covers = ["rust/crates/link/src/pairing.rs"]
checked = "5145677a5"
+++
```

- `title` and `description` are what search engines show. Use the words someone would type
- `weight` is the place in the list, lowest first
- `nav` is the page's short name in lists and `hint` is the line under it
- `group` is one of the groups in the section's `_index.md`
- `covers` and `checked` work like the first line of the files in `docs/`, see [Keeping docs fresh](../../CONTRIBUTING.md#keeping-docs-fresh)

Three more are optional. `next = ["guides/look-better-on-calls.md"]` lists related pages at the end, `describes = "5.3"` is the version the page is about and `meta` adds a small line under the intro.

The menus, the section's list and the search pick the page up from this.

## Writing the text

Link to other pages with `[Pairing fails](@/troubleshooting/pairing-fails.md#firewall)`. The check fails if the page or the heading doesn't exist.

Give each heading a short name that won't change, like `## Windows firewall {#firewall}`. Add `.step` to number it: `## Start streaming {#start .step}`.

Settings are written as a definition list, with the name on one line and what it does under it:

```markdown
Torch
: Turns on the flash as a light, on lenses that have one.
```

These parts are in `site/templates/components.html`:

```markdown
{% <needs> %}
**You need**

- A phone with Android 8 or newer
{% </needs> %}

{% <first> %}
## Restart the app {#restart}

The fix most people need, in a box at the top of a troubleshooting page.
{% </first> %}

{% <fold title="Why zooming in can get sharper"> %}
Detail that most people can skip.
{% </fold> %}

{% <trouble> %}
Nothing opens at all
: What to do about it, at the end of a step.
{% </trouble> %}

{% <tabs group="os" label="Your system"> %}
{% <tab key="linux" name="Linux"> %}
Text for Linux.
{% </tab> %}
{% <tab key="windows" name="Windows"> %}
Text for Windows.
{% </tab> %}
{% </tabs> %}

{% <upcoming version="5.4.0"> %}
Something that isn't in a stable release yet.
{% </upcoming> %}

{{ <shot src="steps/checklist.webp" alt="What the picture shows" /> }}

{% <pictures> %}
{{ <picture src="steps/code-pairing.webp" alt="What the picture shows" caption="The code on the computer" /> }}
{{ <picture src="steps/phone-pair-a-computer.webp" alt="What the picture shows" /> }}
{% </pictures> %}

Click **Add a source**{{ <button_icon name="plus" /> }} or tap the moon button{{ <button_icon name="moon" app="phone" /> }}.

{{ <download os="linux" /> }}

{{ <howto name="pair-a-phone" alt="What happens in the clip" /> }}
```

- `upcoming` shows up folded as "New in the next version". Once that version is released it turns into normal text
- `shot` takes a file from `site/media` and is as wide as the text
- `pictures` puts small `picture`s next to each other, two in a row. On a phone they're stacked. `caption` is optional. Under a term in a list of settings, start the line without an indent
- `button_icon` draws a button's icon after its name, without a space between them. `name` is a file from `rust/crates/ui-kit/ui/icons`, or with `app="phone"` one from `android/app/src/main/res/drawable` without its `ic_`. Look up which icon the button has in the running app. Use it for the first mention in a step, at most two in a sentence and never in a heading. A button without a label is named in words, like "the moon button"
- `howto` shows a clip from `site/media/howto`: `NAME.mp4`, `NAME.av1.mp4` and `NAME-poster.webp`. Narrow windows get the same three named `NAME-vertical`. It loads when it comes into view and stays a poster for people who ask for less motion. The text around it has to make sense without it
- `download` takes `linux`, `windows` or `android`
- Tabs with the same `group` switch together and the site remembers the choice. Use `os` for Linux and Windows and `distro` for distros
- A fold inside a definition list has to be indented by two spaces, like the rest of the text there

## Pictures

To swap a picture, replace the file with one of the same name and shape. They're in these folders of `site/media`:

| Folder | What's in it |
|---|---|
| `pictures` | What the camera sees on the home page, one 1600x900 file for each lens button |
| `hero` | The app's window around that picture, made by `pictures.py` |
| `steps` | Screenshots and drawings in the guides |
| `sky` | The nebula behind every page |
| `lost` | The still planet on the "page not found" page, for browsers that can't draw the moving one |

The pictures of the desktop app are made by `automation/site-media/pictures.py` after each release. [Its README](../../automation/site-media/README.md#after-a-release) explains how to add one. The others in `steps` are [cut from captures](../../automation/site-media/README.md#pictures-of-other-programs-and-the-phone). They all have the same size, background and outline. Crop to the part someone has to find and outline the button they need. Draw another company's app as a simple menu if you can't capture it, and don't make the drawing look like a screenshot of it.

The home page also has room for a photo across its whole width. Add `wide.webp` (2520x1080) and `wide-phone.webp` (1080x1350) to `pictures` and it shows up. Until then the page leaves it out.

The video clips come from [automation/site-media](../../automation/site-media/README.md).

## Rules for the site

- Nothing is loaded from other websites except Cloudflare's visit counter, which is only in the published build. Fonts and scripts are in `site/static`
- No lookbehind (`(?<=` or `(?<!`) in the scripts, since Safari before 16.4 can't read a file with one. The check fails on it
- Addresses don't change. If a page has to move, add its old address to `aliases` in the new page
- The logo is only used in the top bar, the footer and as the tab icon, always in its real shape
