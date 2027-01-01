# SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
# Makes the file for the extension stores: target/gigaraft-extension-<version>.zip
$ErrorActionPreference = 'Stop'
node --test "$PSScriptRoot\test.mjs"
if ($LASTEXITCODE -ne 0) { throw 'The tests failed.' }
$version = (Get-Content "$PSScriptRoot\manifest.json" -Raw | ConvertFrom-Json).version
$target = New-Item -ItemType Directory -Force "$PSScriptRoot\..\target"
$file = Join-Path $target.FullName "gigaraft-extension-$version.zip"
# Not Compress-Archive: Windows PowerShell writes backslashes into the names.
& "$env:SystemRoot\System32\tar.exe" -a -cf $file -C $PSScriptRoot --exclude '*.ps1' --exclude '*.mjs' --exclude package.json `
    manifest.json _locales icons background.js links.js popup.html popup.js sizes.js style.css texts.js welcome.html
if ($LASTEXITCODE -ne 0) { throw 'The file could not be written.' }
$file
