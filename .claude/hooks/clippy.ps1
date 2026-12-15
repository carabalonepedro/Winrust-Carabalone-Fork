# Stop: before Claude ends a turn with changed Rust code, the code must be formatted and pass Clippy without warnings.
# The same state is checked only once. --release: no target\debug left behind.
$raw = (New-Object IO.StreamReader([Console]::OpenStandardInput(), [Text.Encoding]::UTF8)).ReadToEnd()
try { if (($raw | ConvertFrom-Json).stop_hook_active) { exit 0 } } catch { }
Set-Location (Resolve-Path "$PSScriptRoot\..\..").Path
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { exit 0 }
$paths = @(git diff --name-only HEAD -- '*.rs' '*.toml' 2>$null) + @(git ls-files --others --exclude-standard -- '*.rs' '*.toml' 2>$null) | Where-Object { $_ }
if (-not $paths) { exit 0 }

$state = ($paths | ForEach-Object { if (Test-Path -LiteralPath $_) { $_ + (Get-FileHash -LiteralPath $_).Hash } else { $_ } }) -join "`n"
$seen = 'target\clippy-ok.txt'
if ((Test-Path $seen) -and ((Get-Content $seen -Raw) -eq $state)) { exit 0 }

$common = $paths -match '^common/'
$dirs = @()
if ($paths -notmatch '^plugins/(rust-search|chrome-rs)/') { $dirs += '.' }
foreach ($d in 'plugins/rust-search', 'plugins/chrome-rs') { if ($common -or ($paths -match "^$d/")) { $dirs += $d } }
$bad = @()
foreach ($d in $dirs) {
    Push-Location $d
    cmd /c 'cargo fmt --all -- --check >nul 2>&1'
    if ($LASTEXITCODE) { $bad += "${d}: falta formatar (cargo fmt --all)" }
    $out = cmd /c 'cargo clippy --release --workspace --all-targets --message-format=short -- -D warnings 2>&1'
    if ($LASTEXITCODE) { $bad += $out | Where-Object { $_ -match '(error|warning)' -and $_ -notmatch 'could not compile|build failed' } | Select-Object -Unique -First 30 }
    Pop-Location
}
if ($bad) {
    $b = [Text.Encoding]::UTF8.GetBytes("Corrija antes de terminar (rustfmt e Clippy):`n" + ($bad -join "`n") + "`n")
    $e = [Console]::OpenStandardError(); $e.Write($b, 0, $b.Length); $e.Flush()
    exit 2
}
New-Item -ItemType Directory -Force target | Out-Null
[IO.File]::WriteAllText("$PWD\$seen", $state)
exit 0
