# Winrust - Carabalone Fork

Versão modificada do [WinRust](https://github.com/Lemxy/WinRust), de Lemxy: barra de tarefas, Iniciar, explorador de arquivos, busca, Configurações e gerenciador de tarefas do Windows refeitos em Rust. Base: v0.8.3. Uso interno; o autor original não apoia esta versão, então não peça suporte lá.

## O que tem de diferente

- **Sem atualização automática** e sem o `purge`: atualizar é compilar e instalar de novo.
- **Explorador:** painel de visualização, Git (Windows e WSL, ligado pasta por pasta), ícones de código, pastas recentes, abrir no WSL.
- **Barra:** selos de notificação, prévia das janelas, limites do Claude, papel de parede do dia, Iniciar com Recomendados, entalhe integrado ao OpenBot.
- **Ponte para IA (`winrust-mcp`):** leitura de arquivos só nas pastas liberadas, com pedido na tela para liberar outra.

A lista completa, com os motivos, está em [FORK.md](FORK.md). O que falta conferir ou fazer está em [PENDENTES.md](PENDENTES.md).

## Compilar

Precisa do Rust (MSVC) no Windows 10 ou 11.

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\build-all.ps1
```

O instalador sai em `target\release\plugin-launcher.exe`. Ele muda o Windows (esconde a barra original, pode trocar o shell), cria um ponto de restauração antes e desfaz tudo na desinstalação.

Testes: `cargo test --workspace`. No GitHub, a compilação roda só à mão, em Actions > build > Run workflow.

## Licença e créditos

WinRust é de [Lemxy](https://github.com/Lemxy) e colaboradores, sob [MIT](LICENSE-MIT) ou [Apache-2.0](LICENSE-APACHE); este fork segue as mesmas licenças. Os ícones de código são do [Material Icon Theme](https://github.com/material-extensions/vscode-material-icon-theme), sob [MIT](plugins/rust-explorer/icons/LICENSE). O README original está em [README.upstream.md](README.upstream.md).
