# Automation

Scripts and notes for the jobs around Telescope that aren't part of either app or of CI. Nothing in here ships and the apps never import any of it.

- [translation/](translation/README.md): translating both apps cheaply with AI models
- [release-testing/](release-testing/README.md): going through the [release checklist](../docs/development/release-checklist.md) against a nightly on Windows and Linux VMs and the Android emulator
- [end-to-end/](end-to-end/README.md): the real phone app in an emulator against the real desktop app, from pairing to the picture in the virtual camera
- [site-media/](site-media/README.md): remaking the website and README clips from the current desktop app. It also makes how-to clips and pages that compare two builds or show every screen
- [smoothness/](../docs/development/smoothness-benchmark.md): measuring how smooth and late the phone's video comes out over emulated bad Wi-Fi, to compare two builds

Translation leans on the repo's own tool for the desktop's catalogues, `rust/tools/i18n.py`.
