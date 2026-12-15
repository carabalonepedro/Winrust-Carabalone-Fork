# Pendentes do fork

O que foi pedido e ainda não está feito, com o que já se sabe de cada item. A ordem é a sugerida para fazer.

## Para conferir na tela

### Ilha do WinRust integrada à do OpenBot
- **Feito:** com o modo entalhe ligado e o OpenBot aberto, o entalhe vira uma moldura em volta da pílula do OpenBot. Ele acompanha a largura e a altura dela (inclusive quando expande), mostra a hora na asa esquerda e o equalizador na direita, e fica logo abaixo da janela do OpenBot para a pílula aparecer por dentro. Ao passar o mouse ou clicar no entalhe (fora da pílula), ou quando entra uma música nova, ele abre por cima. A posição e o estado da pílula vêm da acessibilidade do Windows, consultada a cada 150 ms enquanto o OpenBot roda, sem enviar nada a ele. Código: `plugins/topbar/src/openbot.rs` e `island.rs`.
- **Falta ver na tela:**
  - se a moldura acompanha a ilha do OpenBot expandida (pedidos de aprovação, atividade de agentes), porque só o estado ocioso foi medido;
  - se a hora cabe na asa em 125 % e 150 %;
  - o comportamento com a barra no topo (lá a moldura não é usada, porque o entalhe fica abaixo da barra).

## A fazer

### Piscadas ao abrir "Configurações de notificações"
- **Causa:** as Configurações do Windows só abrem com o Explorer como shell. O WinRust encerra o próprio painel da área de trabalho, sobe o Explorer, espera o shell e depois devolve. Isso vem do projeto original (`common/src/settings.rs`, `run()`).
- **O que o fork piorou:** encerrar e religar o `ShellAppRuntime` (correção da tela preta) alonga a troca e soma piscadas.
- **Correção completa:** uma página própria de notificações no rust-settings, que liga e desliga as notificações por app pelo registro (`HKCU\Software\Microsoft\Windows\CurrentVersion\Notifications\Settings`). Ela não precisa do shell do Explorer. O item do menu passa a abri-la.

### Selos de notificação na barra (como o do WhatsApp)
- **Pedido:** o número ou ponto de não lidas sobre o ícone, como na barra do Windows.
- **Caminho:** os apps definem o selo com `ITaskbarList3::SetOverlayIcon` (apps Win32) ou com badges de notificação (apps UWP/empacotados, como o WhatsApp da Store). O primeiro chega à barra como mensagem para o dono da barra. O segundo vem da plataforma de notificações (`Windows.UI.Notifications.BadgeUpdateManager`).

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
