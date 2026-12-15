# Render settings reference screenshots.
# Usage (from the repository root):
#   powershell -ExecutionPolicy Bypass -File design/prototype/render.ps1
#   powershell -ExecutionPolicy Bypass -File design/prototype/render.ps1 -Filter root
# Default output: design/screens/settings/ (referenced by docs/12-Settings-Design.md).
# Requires local Chrome and the Noto Sans SC font. Output is 394x802 at 2x (788x1604 PNG).
param(
  [string]$OutDir = '',
  [string]$Filter = ''
)

$ErrorActionPreference = 'Continue'
if (-not $OutDir) { $OutDir = Join-Path $PSScriptRoot '..\screens\settings' }
$chrome = 'C:\Program Files\Google\Chrome\Application\chrome.exe'
if (-not (Test-Path $chrome)) { throw "Chrome not found: $chrome" }

$base = 'file:///' + ((Join-Path $PSScriptRoot 'settings.html') -replace '\\', '/')
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

$shots = @(
  @{ name = 'root';            query = 'screen=settings&theme=light&choice=system' },
  @{ name = 'root-lower';      query = 'screen=settings&theme=light&choice=system&scroll=430' },
  @{ name = 'root-dark';       query = 'screen=settings&theme=dark&choice=system&sys=dark' },
  @{ name = 'root-dark-lower'; query = 'screen=settings&theme=dark&choice=system&sys=dark&scroll=430' },
  @{ name = 'account';         query = 'screen=account' },
  @{ name = 'token';           query = 'screen=account&overlay=token' },
  @{ name = 'reading';         query = 'screen=reading' },
  @{ name = 'notifications';   query = 'screen=notifications&notif=on&quiet=on' },
  @{ name = 'notify-scope';    query = 'screen=notify-scope&notif=on' },
  @{ name = 'sync';            query = 'screen=sync' },
  @{ name = 'offline';         query = 'screen=offline' },
  @{ name = 'backup';          query = 'screen=backup' },
  @{ name = 'feeds';           query = 'screen=feeds' },
  @{ name = 'feed-edit';       query = 'screen=feed-edit&feed=sspai' },
  @{ name = 'feed-add-rss';    query = 'screen=feed-add' },
  @{ name = 'feed-add-rsshub'; query = 'screen=feed-add&addmode=rsshub&preset=ithome' },
  @{ name = 'categories';      query = 'screen=categories' },
  @{ name = 'about';           query = 'screen=about' },
  @{ name = 'privacy';         query = 'screen=privacy' },
  @{ name = 'licenses';        query = 'screen=licenses' },
  @{ name = 'feedback';        query = 'screen=about&overlay=feedback' },
  @{ name = 'logout';          query = 'screen=account&overlay=logout' },
  @{ name = 'remove-feed';     query = 'screen=feed-edit&feed=sspai&overlay=removeFeed' }
)

foreach ($shot in $shots) {
  if ($Filter -and $shot.name -notmatch $Filter) { continue }
  $out = Join-Path $OutDir ($shot.name + '.png')
  $profile = Join-Path $env:TEMP ('fokus-headless-' + [guid]::NewGuid().ToString('N'))
  $url = $base + '?' + $shot.query
  & $chrome --headless=new --disable-gpu --hide-scrollbars --force-device-scale-factor=2 --window-size=394,802 --virtual-time-budget=3000 "--user-data-dir=$profile" "--screenshot=$out" $url 2>&1 | Out-Null
  $code = $LASTEXITCODE
  if (-not (Test-Path $out)) { Write-Host "FAILED $($shot.name) (exit $code)" } else { Write-Host "OK $($shot.name)" }
  Remove-Item -Recurse -Force $profile -ErrorAction SilentlyContinue
}
