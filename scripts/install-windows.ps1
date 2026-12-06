# Install Tinker Agent as a Windows service. Run from an elevated PowerShell.
# Parameters are intentionally explicit so a desktop installer can call this
# without constructing shell snippets from user input.
[CmdletBinding()]
param(
  [Parameter(Mandatory=$true)][string]$Binary,
  [string]$DataDir = "$env:USERPROFILE\tinker\servers",
  [ValidateRange(1024,65535)][int]$Port = 7122,
  [string]$ResultFile = '',
  [switch]$Gui
)
$ErrorActionPreference = 'Stop'
function Write-Step([string]$Name) { if ($Gui) { Write-Output "##tinker-step $Name" } }
$serviceName = 'TinkerAgent'
$root = Join-Path $env:ProgramData 'Tinker'
$config = Join-Path $root 'agent.env'
$installed = Join-Path $root 'tinker-agent.exe'
$log = Join-Path $root 'agent.log'

function Require-Admin {
  $principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
  if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run the installer as Administrator so it can register the Windows service.'
  }
}
function Get-JavaMajor {
  $j = Get-Command java -ErrorAction SilentlyContinue
  if (-not $j) { return 0 }
  $previousErrorActionPreference = $ErrorActionPreference
  try {
    $ErrorActionPreference = 'Continue'
    $versionOutput = (& java -version 2>&1 | Out-String)
  } finally {
    $ErrorActionPreference = $previousErrorActionPreference
  }
  if ($versionOutput -match 'version "(\d+)') { return [int]$Matches[1] }
  return 0
}

Require-Admin
if (-not (Test-Path -LiteralPath $Binary -PathType Leaf)) { throw "Agent binary not found: $Binary" }
Write-Step 'java'
if ((Get-JavaMajor) -lt 25) {
  if (-not (Get-Command winget -ErrorAction SilentlyContinue)) { throw 'Java 25+ is required. Install Eclipse Temurin 25, then retry.' }
  Write-Output 'Installing Eclipse Temurin 25 JRE with winget; this may take a few minutes.'
  & winget install --id EclipseAdoptium.Temurin.25.JRE --exact --accept-source-agreements --accept-package-agreements --disable-interactivity
  if ($LASTEXITCODE -ne 0) { throw 'Could not install Java 25. Install Eclipse Temurin 25 and retry.' }
  $env:Path = @(
    [Environment]::GetEnvironmentVariable('Path', 'Machine')
    [Environment]::GetEnvironmentVariable('Path', 'User')
    $env:Path
  ) -join ';'
  if ((Get-JavaMajor) -lt 25) { throw 'Could not find Java 25 after installation. Restart the installer and retry.' }
}
Write-Step 'agent'
New-Item -ItemType Directory -Force -Path $root,$DataDir | Out-Null
Copy-Item -LiteralPath $Binary -Destination "$installed.new" -Force
Move-Item -LiteralPath "$installed.new" -Destination $installed -Force
Write-Step 'token'
$tokenVal = ''
if (Test-Path $config) {
  $tokenVal = ((Get-Content $config | Where-Object { $_ -like 'TINKER_TOKEN=*' } | Select-Object -First 1) -replace '^TINKER_TOKEN=', '').Trim()
}
if (-not $tokenVal) {
  $tokenVal = -join ((1..32 | ForEach-Object { '{0:x2}' -f (Get-Random -Maximum 256) }))
}
@("TINKER_TOKEN=$tokenVal", "TINKER_DATA_DIR=$DataDir", "TINKER_LISTEN=:$Port") | Set-Content -LiteralPath $config -Encoding ascii
# Restrict the token-bearing config to Administrators and SYSTEM.
& icacls $config /inheritance:r /grant:r '*S-1-5-18:(F)' '*S-1-5-32-544:(F)' | Out-Null
if ($LASTEXITCODE -ne 0) { throw 'Could not secure the Agent configuration file.' }
Write-Step 'service'
if (Get-Service $serviceName -ErrorAction SilentlyContinue) {
  Stop-Service $serviceName -ErrorAction SilentlyContinue
  & sc.exe config $serviceName binPath= "`"$installed`" --service --config `"$config`" --log `"$log`"" start= auto | Out-Null
} else {
  & sc.exe create $serviceName binPath= "`"$installed`" --service --config `"$config`" --log `"$log`"" start= auto DisplayName= 'Tinker Agent'
  if ($LASTEXITCODE -ne 0) { throw 'Windows could not register the Tinker Agent service.' }
}
& sc.exe failure $serviceName reset= 86400 actions= restart/5000/restart/15000/restart/60000 | Out-Null
if (-not (Get-NetFirewallRule -DisplayName 'Tinker Agent' -ErrorAction SilentlyContinue)) {
  New-NetFirewallRule -DisplayName 'Tinker Agent' -Direction Inbound -Action Allow -Protocol TCP -LocalPort $Port -Profile Private | Out-Null
}
Write-Step 'start'
Start-Service $serviceName
$deadline = (Get-Date).AddSeconds(20)
do {
  try {
    $body = '{}'; $headers = @{ Authorization = "Bearer $tokenVal" }
    Invoke-RestMethod -Uri "http://127.0.0.1:$Port/tinker.v1.AgentService/GetInfo" -Method Post -Headers $headers -ContentType 'application/json' -Body $body | Out-Null
    $ip = (Get-NetIPAddress -AddressFamily IPv4 | Where-Object { $_.IPAddress -ne '127.0.0.1' -and $_.PrefixOrigin -ne 'WellKnown' } | Select-Object -First 1 -ExpandProperty IPAddress)
    if (-not $ip) { $ip = '127.0.0.1' }
    if ($ResultFile) {
      @{ token = $tokenVal; address = $ip; port = $Port; dataDir = $DataDir; configFile = $config; pid = '' } | ConvertTo-Json -Compress | Set-Content -LiteralPath $ResultFile -Encoding utf8
    }
    Write-Output "Tinker Agent installed and running. Data: $DataDir; port: $Port"
    exit 0
  } catch { Start-Sleep -Milliseconds 500 }
} while ((Get-Date) -lt $deadline)
throw "Service did not become healthy. Inspect $log and Windows Services for Tinker Agent."
