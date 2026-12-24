# WinRust Carabalone Fork

Fork open source do Lemxy/WinRust: programas Win32 em Rust que substituem partes do Windows.
O que mudou: `FORK.md`. O que falta: `PENDENTES.md`.

## Comandos

- Instalador completo: `powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-all.ps1` (sai em `target/release/plugin-launcher.exe`)
- Testes: `cargo test --release --workspace`
- A Busca e o Cine são projetos à parte: rode `cargo test --release` em `plugins/rust-search` e `plugins/cine`
- Só o `common`: `cargo test --release -p winrust-common --features text`
- Formato: `cargo fmt --all`. Lint: `cargo clippy --release --workspace --all-targets -- -D warnings`. Repita os dois em `plugins/rust-search`, `plugins/chrome-rs` e `plugins/cine`
- Ver uma janela sem abrir nada na tela: skill `foto`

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
- Thread separada não pode chamar `GetWindowText`: espera pela nossa própria janela e trava. Use `InternalGetWindowText`.
- Exe que acabou de ser encerrado ainda prende o arquivo: copie com `proc::copy_over`.
- O notebook do usuário é mais lento que o PC de mesa: meça o tempo por quadro antes e depois.

## Automação (`.claude/`)

- Ao editar um `.rs`, o rustfmt formata o arquivo. Ao terminar, o Clippy precisa passar sem avisos.
- Uma trava recusa escrever no repositório do Lemxy e rodar o instalador. Não contorne: conte ao usuário.
- Antes de publicar ou depois de mexer em processos, instalação ou threads: agente `revisor-winrust`.

## Regras

- Nunca enviar nada ao `upstream` (Lemxy).
- Commit, push e release só com aprovação.
- Testes não abrem janelas na tela nem mudam configurações reais.

## Publicar uma versão

Siga `.claude/skills/publicar/SKILL.md`, só com aprovação do usuário.

## Agent skills

### Issue tracker

Issues live in the GitHub repo `carabalonepedro/Winrust-Carabalone-Fork`, never in the upstream one. See `docs/agents/issue-tracker.md`.

### Triage labels

The five default names (`needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`). See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: one `CONTEXT.md` and `docs/adr/` at the root. See `docs/agents/domain.md`.
