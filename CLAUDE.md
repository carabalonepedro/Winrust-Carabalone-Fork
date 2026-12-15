# WinRust Carabalone Fork

Fork privado do Lemxy/WinRust: programas Win32 em Rust que substituem partes do Windows.
O que mudou: `FORK.md`. O que falta: `PENDENTES.md`.

## Comandos

- Instalador completo: `powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-all.ps1` (sai em `target/release/plugin-launcher.exe`)
- Testes: `cargo test --release --workspace`
- A Busca é um projeto à parte: rode `cargo test --release` em `plugins/rust-search`
- Só o `common`: `cargo test --release -p winrust-common --features text`

## Estrutura

- `src/`: instalador, com todos os programas embutidos
- `common/`: estilo, textos, animação e processos, usados por todos
- `plugins/`: um programa por pasta (`topbar` = barra, `rtaskmgr-win32` = Gerenciador)
- `ReShell/`: atalhos de teclado; `tools/winrust-mcp`: ponte para IA

## Armadilhas

- Texto na tela usa `t!`/`tf!`: russo, inglês e depois `pt:` e os outros. Nos testes sai em russo.
- Desenhe com `text::draw_text` e `text::round_box`, que guardam o resultado. Abrir Direct2D ou GDI+ a cada item trava as animações.
- Animação: use `common/src/motion.rs`, não crie tempos próprios.
- Nada lento na thread da janela.
- O Gerenciador roda com SeDebugPrivilege: encerre processos só por `sys::kill`.
- Um teste do `rust-explorer` cai às vezes em `combase.dll`; já acontecia na fork.4.

## Regras

- Nunca enviar nada ao `upstream` (Lemxy).
- Commit, push e release só com aprovação, e só com o repositório privado.
- Testes não abrem janelas na tela nem mudam configurações reais.

## Agent skills

### Issue tracker

Issues live in the private GitHub repo `carabalonepedro/Winrust-Carabalone-Fork`, never in the upstream one. See `docs/agents/issue-tracker.md`.

### Triage labels

The five default names (`needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`). See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: one `CONTEXT.md` and `docs/adr/` at the root. See `docs/agents/domain.md`.
