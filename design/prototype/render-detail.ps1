# Render detail-page mockup screenshots.
# Usage (from the repository root):
#   powershell -ExecutionPolicy Bypass -File design/prototype/render-detail.ps1
#   powershell -ExecutionPolicy Bypass -File design/prototype/render-detail.ps1 -Filter gallery
# Default output: design/screens/detail/ (referenced by docs/13-Detail-Design.md).
param(
  [string]$OutDir = '',
  [string]$Filter = ''
)

$ErrorActionPreference = 'Continue'
if (-not $OutDir) { $OutDir = Join-Path $PSScriptRoot '..\screens\detail' }
$chrome = 'C:\Program Files\Google\Chrome\Application\chrome.exe'
if (-not (Test-Path $chrome)) { throw "Chrome not found: $chrome" }
$base = 'file:///' + ((Join-Path $PSScriptRoot 'detail.html') -replace '\\', '/')
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

$shots = @(
  @{ name = 'long';                query = 'capture=1&article=long&theme=light&size=1' },
  @{ name = 'long-mid';            query = 'capture=1&article=long&theme=light&size=1&scroll=760' },
  @{ name = 'long-large';          query = 'capture=1&article=long&theme=light&size=3' },
  @{ name = 'long-dark';           query = 'capture=1&article=long&theme=dark&size=1' },
  @{ name = 'short';               query = 'capture=1&article=short&theme=light&size=1' },
  @{ name = 'gallery';             query = 'capture=1&article=gallery&theme=light&size=1' },
  @{ name = 'gallery-fail';        query = 'capture=1&article=gallery&theme=light&size=1&galleryfail=1&scroll=460' },
  @{ name = 'video';               query = 'capture=1&article=video&theme=light&size=1' },
  @{ name = 'video-link';          query = 'capture=1&article=video&theme=light&size=1&video=link' },
  @{ name = 'player';              query = 'capture=1&article=video&theme=light&size=1&player=1&playing=1' },
  @{ name = 'link';                query = 'capture=1&article=link&theme=light&size=1' },
  @{ name = 'link-missing';        query = 'capture=1&article=link&theme=light&size=1&link=missing' },
  @{ name = 'missing';             query = 'capture=1&article=missing&theme=light&size=1' },
  @{ name = 'missing-fail';        query = 'capture=1&article=missing&theme=light&size=1&fault=body-fail' },
  @{ name = 'body-fail';           query = 'capture=1&article=long&theme=light&size=1&fault=body-fail' },
  @{ name = 'gallery-dark';        query = 'capture=1&article=gallery&theme=dark&size=1' },
  @{ name = 'video-dark';          query = 'capture=1&article=video&theme=dark&size=1' },
  @{ name = 'link-dark';           query = 'capture=1&article=link&theme=dark&size=1' },
  @{ name = 'missing-dark';        query = 'capture=1&article=missing&theme=dark&size=1' },
  @{ name = 'list';                query = 'capture=1&screen=list&theme=light&read=long' },
  @{ name = 'list-dark';           query = 'capture=1&screen=list&theme=dark&read=long' }
)

foreach ($shot in $shots) {
  if ($Filter -and $shot.name -notmatch $Filter) { continue }
  $out = Join-Path $OutDir ($shot.name + '.png')
  $profile = Join-Path $env:TEMP ('fokus-detail-' + [guid]::NewGuid().ToString('N'))
  $url = $base + '?' + $shot.query
  & $chrome --headless=new --disable-gpu --hide-scrollbars --force-device-scale-factor=2 --window-size=394,802 --virtual-time-budget=4000 "--user-data-dir=$profile" "--screenshot=$out" $url 2>&1 | Out-Null
  if (-not (Test-Path $out)) { Write-Host "FAILED $($shot.name)" } else { Write-Host "OK $($shot.name)" }
  Remove-Item -Recurse -Force $profile -ErrorAction SilentlyContinue
}
