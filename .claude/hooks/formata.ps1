# PostToolUse: formats the Rust file that was just edited.
$raw = (New-Object IO.StreamReader([Console]::OpenStandardInput(), [Text.Encoding]::UTF8)).ReadToEnd()
try { $f = "$(($raw | ConvertFrom-Json).tool_input.file_path)" } catch { exit 0 }
$root = (Resolve-Path "$PSScriptRoot\..\..").Path
if ($f -notlike '*.rs' -or -not (Test-Path -LiteralPath $f)) { exit 0 }
$f = (Resolve-Path -LiteralPath $f).Path
if (-not $f.StartsWith("$root\", 'OrdinalIgnoreCase')) { exit 0 }
# a file that does not parse yet is left alone; clippy tells at the end of the turn
& rustfmt --edition 2024 --config-path "$root\rustfmt.toml" $f 2>$null | Out-Null
exit 0
