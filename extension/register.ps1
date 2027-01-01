# SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
# Lets gigaraft: links open a Gigaraft that you have built yourself. The Store package does not need this.
# Only for your own Windows account. Undo it with: .\register.ps1 -Remove
param([string]$Program, [string]$Data, [switch]$Remove)
$ErrorActionPreference = 'Stop'
$key = 'HKCU:\Software\Classes\gigaraft'
if ($Remove) {
    if (Test-Path $key) { Remove-Item $key -Recurse }
    return
}

$Program = (Resolve-Path $Program).Path
if ((Split-Path $Program -Leaf) -ne 'Gigaraft.exe') { throw 'Give the path of Gigaraft.exe.' }
$command = "`"$Program`""
if ($Data) { $command += " --data `"$((Resolve-Path $Data).Path)`"" }
New-Item "$key\shell\open\command" -Force | Out-Null
Set-Item $key 'URL:Gigaraft'
New-ItemProperty $key 'URL Protocol' -Value '' -Force | Out-Null
Set-Item "$key\shell\open\command" "$command `"%1`""
Get-ItemPropertyValue "$key\shell\open\command" '(default)'
