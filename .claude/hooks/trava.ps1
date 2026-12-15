# PreToolUse: stops two accidents, a write to the original project (Lemxy) and running the installer on this PC.
# Exit 2 blocks the call and shows the message to Claude. A guard against slips, not a security boundary.
$raw = (New-Object IO.StreamReader([Console]::OpenStandardInput(), [Text.Encoding]::UTF8)).ReadToEnd()
function Stop-Call($m) {
    $b = [Text.Encoding]::UTF8.GetBytes("Trava do projeto: $m`n")
    $e = [Console]::OpenStandardError(); $e.Write($b, 0, $b.Length); $e.Flush()
    exit 2
}
try { $j = $raw | ConvertFrom-Json } catch { Stop-Call 'não consegui ler o comando.' }
$in = $j.tool_input

if ($j.tool_name -like 'mcp__*') {
    if ("$($in.owner)" -eq 'Lemxy') { Stop-Call 'nada é enviado ao repositório original (Lemxy).' }
    exit 0
}
$cmd = "$($in.command)" -replace '\\\r?\n', ' ' -replace '`\r?\n', ' '

# each simple command, without what may come before the program's name
foreach ($part in ($cmd -split '\r?\n|;|&&|\|\||\||\$\(|(?<!&)&(?=\s)|[{}]')) {
    $c = $part.Trim().TrimStart('(').Trim()
    $before = '^(?:&\s*|[A-Za-z_]\w*=(?:"[^"]*"|''[^'']*''|\S*)\s+|(?:if|then|do|else|time|exec|nohup|env|sudo|command|call)\s+|timeout\s+\S+\s+|(?:bash|sh|powershell|pwsh|cmd)(?:\.exe)?\s+(?:(?:-\w+|/\w)\s+(?:Bypass\s+)?)*["'']?)'
    while ($c -match $before -and $matches[0]) { $c = $c.Substring($matches[0].Length).TrimStart() }

    if ($c -match '^git(?:\.exe)?\s') {
        if ($c -match '\spush(\s|$)' -and $c -match '(\supstream(\s|$)|Lemxy/)') { Stop-Call 'push para o projeto original (Lemxy) não é permitido. Use origin.' }
        if ($c -match '\sremote\s+(set-url|add)\s' -and $c -match '(--push\s+upstream|Lemxy/)' -and $c -notmatch '\sDISABLED') { Stop-Call 'o envio ao projeto original (Lemxy) fica desligado.' }
    }
    if ($c -match '^gh(?:\.exe)?\s+(issue|pr|release|label|repo|workflow)\s+(create|edit|comment|close|reopen|delete|merge|review|upload|transfer|lock|run|fork|sync)\b') {
        if ($c -notmatch '(?i)carabalonepedro/Winrust-Carabalone-Fork') { Stop-Call 'sem -R carabalonepedro/Winrust-Carabalone-Fork o gh pode escrever no projeto original (Lemxy).' }
    }
    if ($c -match '^gh(?:\.exe)?\s+api\s' -and $c -match 'Lemxy/' -and $c -match '\s(-X|--method|-f|-F|--field|--raw-field|--input)\b' -and $c -notmatch '(-X|--method)[ =]?GET\b') { Stop-Call 'nada é enviado ao projeto original (Lemxy).' }

    $start = '^(?:(?:start|saps|Start-Process|ii|Invoke-Item|explorer(?:\.exe)?)\s+(?:-FilePath\s+|""\s+|/\w+\s+)*)?'
    if ($c -match ($start + '(?:"[^"]*|''[^'']*|[^\s"'']*)(?<![\w-])(plugin-launcher|WinRust-fork)(\.exe)?["'']?(\s|$)') -and $c -notmatch '^(plugin-launcher|WinRust-fork)\s*[:=]') { Stop-Call 'quem roda o instalador é o usuário.' }
    if ($c -match '^cargo(?:\.exe)?\s+(run|r)(\s|$)' -and ($c -notmatch '\s(-p|--package|--bin|--example|--manifest-path)[\s=]' -or $c -match 'plugin-launcher')) { Stop-Call 'cargo run aqui abre o instalador. Indique outro programa com -p.' }
    if ($c -match '^(?:-File\s+)?["'']?[^\s"'']*(update-plugin|dev-update|user-mode)\.ps1') { Stop-Call 'este script instala no PC; quem instala é o usuário.' }
    if ($c -match '^(?:-File\s+)?["'']?[^\s"'']*scripts[\\/](publish|release)\.ps1') { Stop-Call 'este script publica no projeto original. Siga a skill publicar.' }
}
exit 0
