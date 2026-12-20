# Збирає src-tauri/resources/terrapolis-lan-agent.jar (потрібен JDK 9+ у PATH: javac і jar).
# Готовий jar лежить у репозиторії, тож cargo build / cargo tauri build працюють і без JDK —
# цей скрипт потрібен лише після зміни LanOfflineAgent.java.
#
#   powershell -ExecutionPolicy Bypass -File lan-agent/build.ps1

$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$out = Join-Path $root 'build'
$classes = Join-Path $out 'classes'
$jar = Join-Path $root '..\src-tauri\resources\terrapolis-lan-agent.jar'

if (Test-Path $out) { Remove-Item -Recurse -Force $out }
New-Item -ItemType Directory -Force $classes | Out-Null
New-Item -ItemType Directory -Force (Split-Path $jar) | Out-Null

# --release 8: той самий class-файл працює на Java 8 (Minecraft 1.7.10–1.16) і на Java 17/21/25.
# -g:none — без налагоджувальної інформації, щоб jar лишався крихітним.
& javac --release 8 -g:none -encoding UTF-8 -d $classes (Join-Path $root 'src\main\java\dev\terrapolis\lan\LanOfflineAgent.java')
if ($LASTEXITCODE -ne 0) { throw 'javac failed' }

if (Test-Path $jar) { Remove-Item -Force $jar }
& jar --create --file $jar --manifest (Join-Path $root 'MANIFEST.MF') -C $classes .
if ($LASTEXITCODE -ne 0) { throw 'jar failed' }

Remove-Item -Recurse -Force $out
$size = (Get-Item $jar).Length
if ($size -ge 25KB) { throw "terrapolis-lan-agent.jar is $size bytes (limit 25 KB)" }
Write-Host "terrapolis-lan-agent.jar: $size bytes"
