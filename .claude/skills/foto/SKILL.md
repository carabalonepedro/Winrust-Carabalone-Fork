---
name: foto
description: Fotografa uma janela do WinRust sem abrir nada na tela do usuário nem tocar nas configurações reais. Use para conferir mudança visual, clicar na interface em teste, comparar Brasa e Zinco, ou medir o tempo por quadro.
---

# Foto de uma janela

Compile só o programa (`cargo build --release -p topbar`) e rode da raiz do projeto, com a saída na pasta temporária da sessão:

```bash
python .claude/skills/foto/foto.py SAIDA.png --style brasa --wait 2 --size 1500,900 --click 30,30 --sleep 1 -- target/release/rust-explorer.exe 'C:\Windows\System32'
```

Depois abra o PNG com Read e olhe. As ações rodam na ordem escrita; `foto.py` sem argumentos lista todas.

| Programa | Comando depois do `--` |
|---|---|
| Barra e painéis | `topbar.exe --preview bar` (ou `claude`, `mem`, `cpu`, `cal`, `quick`, `start`) |
| Gerenciador | `rtaskmgr-win32.exe --preview` |
| Mapa do Disco | `wiztree.exe --preview` |
| Explorador | `rust-explorer.exe <pasta>` |
| Configurações | `rust-settings.exe` |

## Cuidados

- O script isola as pastas de configuração e encerra só o programa que abriu. **O registro do Windows não é isolado.** Nas Configurações, clique só na barra lateral, nunca em chaves ou botões. No Gerenciador, use sempre `--preview`.
- `--preview claude` consulta o uso real da conta. Não mostre nem registre o token.
- Confira os dois visuais (`--style brasa` e `--style zinco`) quando mudar cor ou desenho.
- O instalador é recusado.

## Medir o tempo por quadro

Não há medidor pronto nos programas. Ponha um `Instant` temporário em volta do `paint` da janela, grave num arquivo passado por `--env WR_T=arquivo`, e compare a mediana antes e depois com as mesmas ações. Tire o código antes do commit (`grep -rn WR_T --include=*.rs .` deve sair vazio).
