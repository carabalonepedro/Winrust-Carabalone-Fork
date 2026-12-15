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

### Widget "Limites do Claude"
- **Visto na tela:** funciona. O visual dos widgets entra na revisão de design.
- **Feito:** a chave em Configurações da barra > Widgets mostra `Claude 5h 12% · 7d 49%` com o login do Claude Code. Consulta a cada 5 min e nunca renova o token.
- **Limite:** o endereço de uso (`/api/oauth/usage`) não é documentado e pode mudar.

## A fazer

### Selos de notificação
- **Feito:** o ícone de cada app mostra o selo que o próprio app manda para a barra (o WhatsApp põe as mensagens não lidas), como no Windows: um número até "99+" ou um ponto. A barra lê, só para leitura, o banco onde o Windows guarda esses selos (`wpndatabase.db`) a cada 4 s.
- **Visto na tela:** funciona (WhatsApp 95). O desenho está apagado demais: entra na revisão de design.
- **Limite:** só apps da Store mandam selo assim. Apps comuns que usam `SetOverlayIcon` falam com a barra do Explorer e ainda não aparecem.

### Mostrar a janela ao passar o mouse na miniatura (peek)
- **Feito:** com o mouse parado meio segundo numa miniatura, a janela aparece na tela e as outras ficam transparentes. Passar para outra troca na hora; sair ou clicar desfaz. Usa a mesma chamada do DWM que o Explorer (exportação 113 do dwmapi.dll, tipo 3).
- **Visto na tela:** funciona (a espera de meio segundo recomeçava a cada 150 ms; corrigido). O visual ficou ruim e entra na revisão de design.

### Fundo do pedido de confirmação (UAC)
- **Pedido:** quando o UAC pede confirmação, o fundo fica todo preto. No Windows, a tela atrás fica escurecida e translúcida.
- **Por que acontece:** o UAC mostra o pedido numa área de trabalho separada (a "área de trabalho segura"). O fundo é uma foto da tela que o Windows tira antes de trocar. Sem o Explorer como shell, essa foto parece sair preta. Falta descobrir por quê.
- **Onde olhar:** se a barra ou o papel de parede do WinRust usam camadas que a captura não pega, e o valor `PromptOnSecureDesktop` (desligar resolve o fundo, mas tira a proteção da área segura; não é a solução).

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

### Revisão de design (depois de implementar tudo)
- **Pedido:** uma repaginada geral do visual, feita quando todos os recursos pedidos estiverem prontos.
- **Widgets:** CPU, memória, Limites do Claude e os dos mods.
- **Prévia da janela (peek):** funciona, mas o efeito do Windows (as outras janelas como vidro) ficou feio. Rever a transição, as miniaturas e talvez trocar pelo próprio desenho da barra (camada escurecida com `DwmRegisterThumbnail`).
- **Selos dos apps:** hoje usam a cor de destaque, com pouco contraste. Rever cor, tamanho e borda junto com o resto (referência: o selo vermelho do Windows 11).

## Resíduos no PC do usuário (não precisam de código)
- **Backup antigo do DoSvc:** a instalação anterior deixou os valores `DoSvc=2` e `DoSvcState=4` em `HKLM\SOFTWARE\plugin-launcher\rust-explorer`. Eles são inofensivos: ao desinstalar, restauram o valor que o serviço já tem. A versão nova não grava mais esses valores quando o Windows recusa a mudança.
- **Arquivos antigos em `C:\ProgramData\WinRust`:** os de estilo, cores, tamanhos e idioma passam a valer só como origem da cópia para `%LOCALAPPDATA%\WinRust`. Podem ser apagados depois que a versão nova rodar uma vez.

## Descartado
- **Ferramenta própria de print:** o usuário prefere a que já vem no WinRust (PrtSc na barra, `plugins/topbar/src/clip.rs`).
