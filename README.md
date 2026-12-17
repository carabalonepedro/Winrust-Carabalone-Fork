# WinRust - Carabalone Fork

Versão modificada open source do [WinRust](https://github.com/Lemxy/WinRust), de Lemxy: barra de tarefas, Iniciar, explorador de arquivos, busca, Configurações e gerenciador de tarefas do Windows refeitos em Rust. Base: v0.8.3. O autor original não apoia esta versão, então não abra issues nem peça suporte no repositório original.

> **English summary:** Open-source modified fork of [Lemxy/WinRust](https://github.com/Lemxy/WinRust) v0.8.3 (Windows taskbar, Start menu, file explorer, search, Settings, and Task Manager rewritten in Rust). Removes the silent SYSTEM auto-updater, irreversible `purge`, Defender/VBS weakening switches, and IFEO hijacking; adds an on-demand SHA-256-verified GitHub Releases updater (in Settings > Bar), DirectWrite/Direct2D rendering, Git/WSL integration and preview pane in the explorer, redesigned extra tools, and a read-only local MCP bridge (`winrust-mcp`).

## O que tem de diferente

- **Atualização sob demanda (sem tarefa SYSTEM):** em **Configurações > Barra**, você pode conferir se há uma nova release no GitHub (por comparação de SHA-256) e baixar/instalar diretamente com verificação de integridade.
- **Segurança reforçada:** sem `purge` (remoção irreversível de apps), sem exclusões automáticas do Defender, sem desligamento de VBS/HVCI e sem redirecionamento por IFEO `Debugger`.
- **Explorador:** painel de visualização, Git (Windows e WSL, ligado pasta por pasta), ícones de código, pastas recentes, abrir no WSL.
- **Barra:** selos de notificação, prévia das janelas, limites do Claude, Tailscale, papel de parede do dia, Iniciar com Recomendados, entalhe integrado ao OpenBot.
- **Ponte para IA (`winrust-mcp`):** leitura de arquivos só nas pastas liberadas, com pedido na tela para liberar outra.

A lista completa, com os motivos, está em [FORK.md](FORK.md). O que falta conferir ou fazer está em [PENDENTES.md](PENDENTES.md).

## Compilar

Precisa do Rust (MSVC) no Windows 10 ou 11.

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\build-all.ps1
```

O instalador sai em `target\release\plugin-launcher.exe`. Ele muda o Windows (esconde a barra original, pode trocar o shell), cria um ponto de restauração antes e desfaz tudo na desinstalação.

Testes: `cargo test --workspace` e `cargo test` em `plugins/rust-search`.

## Code Signing Policy

Free code signing is provided by [SignPath.io](https://signpath.io), using a certificate issued by the **SignPath Foundation** (application pending / active upon approval).

- **Publisher:** Signed Windows binaries will display **SignPath Foundation** as the publisher.
- **Build provenance:** Only official release binaries (`WinRust-fork.exe`, `winrust-mcp.exe`) built via GitHub Actions from tagged commits on `carabalonepedro/Winrust-Carabalone-Fork` are submitted for signing. Locally compiled binaries are never signed.
- **Governance:** Releases are reviewed and approved by the repository maintainer (`@carabalonepedro`) with MFA enabled. See [SECURITY.md](SECURITY.md) for full details and vulnerability reporting.

## Licença e créditos

WinRust é de [Lemxy](https://github.com/Lemxy) e colaboradores, sob [MIT](LICENSE-MIT) ou [Apache-2.0](LICENSE-APACHE); este fork segue as mesmas licenças (`MIT OR Apache-2.0`). Os ícones de código são do [Material Icon Theme](https://github.com/material-extensions/vscode-material-icon-theme), sob [MIT](plugins/rust-explorer/icons/LICENSE). O README original está em [README.upstream.md](README.upstream.md).
