# Pendentes do fork

O que foi pedido e ainda não está feito, com o que já se sabe de cada item. A ordem é a sugerida para fazer.

## Para conferir na tela

### Ilha do WinRust integrada à do OpenBot
- **Feito:** com o modo entalhe ligado e o OpenBot aberto, o entalhe vira uma moldura em volta da pílula do OpenBot. Ele acompanha a largura e a altura dela (inclusive quando expande), mostra a hora na asa esquerda e o equalizador na direita, e fica logo abaixo da janela do OpenBot para a pílula aparecer por dentro. Ao passar o mouse ou clicar no entalhe (fora da pílula), ou quando entra uma música nova, ele abre por cima. A posição e o estado da pílula vêm da acessibilidade do Windows, consultada a cada 150 ms enquanto o OpenBot roda, sem enviar nada a ele. Código: `plugins/topbar/src/openbot.rs` e `island.rs`.
- **Falta ver na tela:**
  - se a moldura acompanha a ilha do OpenBot expandida (pedidos de aprovação, atividade de agentes), porque só o estado ocioso foi medido;
  - se a hora cabe na asa em 125 % e 150 %;
  - o comportamento com a barra no topo (lá a moldura não é usada, porque o entalhe fica abaixo da barra).

### Página própria de notificações
- **Feito:** "Configurações de notificação" (menu do relógio) e qualquer `ms-settings:notifications` abrem a página Notificações do rust-settings. Ela tem o liga/desliga geral, tela de bloqueio, som e um interruptor por app, sem trocar de shell.
- **Falta ver na tela:** se as mudanças valem na hora para todos os apps (são os mesmos valores que o app Configurações grava) e se os nomes dos apps aparecem certos.

### Faixa branca embaixo do WhatsApp maximizado
- **Hipótese:** o Explorer, por baixo, devolve a área de trabalho para a tela inteira; o Windows estica as janelas maximizadas e a barra encolhe de volta. O WhatsApp (WinUI/WebView2) não refaz o layout.
- **Feito:** ao reajustar uma janela maximizada, a barra também pede o recálculo da moldura (`SWP_FRAMECHANGED`), e cada mudança de área de trabalho vai para `%LOCALAPPDATA%\WinRust\work-area.log`.
- **Falta:** quando a faixa aparecer, conferir o log para confirmar a hipótese.

### Outros usos de IFEO (mesma técnica que o antivírus marcou)
- A pesquisa: o instalador bloqueia `SearchHost.exe` com `cmd.exe /c exit`.
- O botão opcional da página Velocidade do rtaskmgr, que bloqueia processos do shell com `systray.exe`. Vem desligado.
- O wintools, que substitui programas do Windows.
- Por enquanto nenhum deles foi marcado, mas qualquer um pode ser. Decidir se ficam.

## A fazer

### Selos de notificação
- **Feito:** o ícone de cada app na barra mostra, num selo vermelho, quantas notificações dele estão na central (até "9+"). A barra relê a central a cada 4 s e identifica o app pelo ID ou pelo pacote.
- **Falta ver na tela:** posição e tamanho do selo nas barras horizontal e vertical; o WhatsApp, quando chegar mensagem.
- **Limite:** são as notificações da central, não o número que o app desenharia no ícone (SetOverlayIcon vai para a barra do Explorer, que não aparece). Apps sem ID próprio nas notificações não ganham selo.

### Mostrar a janela ao passar o mouse na miniatura (peek)
- **Pedido:** ao passar o mouse na miniatura da barra, a janela aparece na tela e as outras ficam transparentes, como no Windows.
- **Caminho:** DWM tem a função não documentada `DwmpActivateLivePreview` (ordinal 113 do dwmapi.dll). A alternativa documentada é desenhar a janela com `DwmRegisterThumbnail` em uma camada de tela cheia. As miniaturas ficam em `plugins/topbar/src/thumbs.rs`.

### Menu Iniciar como hub
- **Pedido:** um Iniciar organizado como o do Windows 11, com seções (fixados, recomendados, todos os apps) e não só uma lista simples.
- **Código:** a janela do Iniciar fica em `plugins/topbar/src/fly.rs` (`Kind::Start`).

### Escala e nitidez em todos os apps
- **Feito:** o texto está em DirectWrite (`common/src/text.rs`) e os cantos estão lisos.
- **Falta:**
  - **DPI por monitor.** Os apps chamam `SetProcessDPIAware` (DPI do sistema), então ficam borrados ao mover entre monitores com escalas diferentes. O certo é `SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2)` e tratar `WM_DPICHANGED` em cada janela.
  - **Listas e caixas do próprio Windows** (a lista de arquivos do explorador, por exemplo) ainda desenham com GDI. Elas ficam nítidas com o DPI por monitor, mas não com DirectWrite.
  - **Rótulos da área de trabalho** usam GDI+ com `AntiAliasGridFit`; podem passar para `text::draw_text`.
  - **Design dos apps:** revisão visual de cada app (espaçamentos, ícones, estados de hover), pedida junto.

## Resíduos no PC do usuário (não precisam de código)
- **Backup antigo do DoSvc:** a instalação anterior deixou os valores `DoSvc=2` e `DoSvcState=4` em `HKLM\SOFTWARE\plugin-launcher\rust-explorer`. Eles são inofensivos: ao desinstalar, restauram o valor que o serviço já tem. A versão nova não grava mais esses valores quando o Windows recusa a mudança.
- **Arquivos antigos em `C:\ProgramData\WinRust`:** os de estilo, cores, tamanhos e idioma passam a valer só como origem da cópia para `%LOCALAPPDATA%\WinRust`. Podem ser apagados depois que a versão nova rodar uma vez.

## Descartado
- **Ferramenta própria de print:** o usuário prefere a que já vem no WinRust (PrtSc na barra, `plugins/topbar/src/clip.rs`).
