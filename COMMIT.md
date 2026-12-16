Add Windows installer and Windows release build

- Add install.ps1 to install, update or uninstall cviz on Windows
  with SHA-256 checksum verification and user PATH handling
- Replace a running cviz.exe by moving it aside before installing
- Point install.sh users on Git Bash/MSYS to install.ps1
- Package Windows builds as a zip in package-release.sh
- Add test-install.ps1 to test upgrades, repeat runs and PATH
  cleanup with Windows PowerShell 5.1
- Build, test and package x86_64-pc-windows-msvc in CI, syntax-check
  the PowerShell scripts, and publish the zip and install.ps1
- Document Windows install and installer options in README

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
