# Installer plugins

`ShellExecAsUser` lets the elevated NSIS installer ask the running Explorer
shell to launch the BatteryLog tray at normal (non-admin) user privilege
after an upgrade.

- Upstream: <https://nsis.sourceforge.io/ShellExecAsUser_plug-in>
- Download used: <https://nsis.sourceforge.io/mediawiki/images/1/1d/ShellExecAsUserUnicodeUpdate.zip>
- License: zlib/libpng (as stated on the NSIS wiki page)
- Contents: `x86-unicode/ShellExecAsUser.dll`, original `Readme.txt`, and the
  upstream C++ sources under `ShellExecAsUser-sources/`.
