# AGILANG language logo

<img src="agilang-logo.png" width="168" alt="AGILANG">

Use `agilang logo my-agilang.png` to export the original transparent PNG.
The command creates a new file and refuses an existing path.

| Destination | Asset |
|---|---|
| Original artwork and CLI export | [PNG](agilang-logo.png) |
| Windows and browser tabs | [ICO](agilang.ico) or [32 px PNG](agilang-32.png) |
| Apple touch icon | [180 px PNG](agilang-180.png) |
| Web app manifests and Linux launchers | [192 px PNG](agilang-192.png) and [512 px PNG](agilang-512.png) |
| VS Code AGI and AGS files | [128 px PNG](../../editors/vscode/icons/agilang.png) |
| AGI Kernel graphics | [64 px BGRA](../../kernel/logo.bgra) |

Run `bash assets/branding/export.sh` with ImageMagick to regenerate the
derived assets. Ordinary builds use the committed files. The existing
`editor/vscode-agilang` extension keeps its separate AGI and AGS icons.
The alternate `editors/vscode` package now includes the language mark.
