# Pendentes do fork

O que foi pedido e ainda não está feito, com o que já se sabe de cada item. A ordem é a sugerida para fazer.

## Para conferir na tela

### Depois da fork.58
- **Iniciar (fixados da barra):** fixar no Iniciar um `.lnk` da `TaskBar` copia o atalho para `%APPDATA%\topbar-start\` (tanto ao fixar quanto ao desafixar da barra), preservando argumentos de perfis, ícone e AppUserModelID; `start_pinned` e `rs-launcher` reconhecem a cópia e só apagam cópias próprias. **Falta ver:** fixar um app na barra, adicionar ao Iniciar, desafixar da barra e abrir pelo Iniciar (também com dois perfis do Edge).
- **Silenciar programas minimizados (`calm.rs`, `rtaskmgr`):** novo interruptor na aba Aceleração coloca apps minimizados sem áudio ativo em EcoQoS + prioridade de memória baixa, guardado em `HKLM\SOFTWARE\WinRust\rtaskmgr\QuietBackground`. **Falta ver:** ligar na tela, minimizar um app pesado e confirmar queda de uso sem engasgo ao restaurar.
- **Barra (UX diário Win32):** bateria de periféricos sem fio (Bluetooth + receptores Logitech HID++ 2.0) com toggle nas configurações; mixer de volume nativo por aplicativo (botão direito no ícone de som); histórico `Win+V` com cartões multilinhas, miniaturas e fixados; gestão de janelas `Win+Setas` / `Win+M` / `Win+Shift+M` / `Win+Home` + restauração de tamanho ao arrastar + prévia translúcida de encaixe; Modern Standby (`AoAc`) e manter mudo ao abaixar volume. **Falta ver:** bateria do mouse/teclado Logitech na barra real, mixer por app, `Win+V` com texto/print e `Win+Setas` em janela maximizada.
- **Explorador 3 linhas + PhotoView Crop + `text:` na busca:** topo de 3 linhas no estilo Windows 11 mantendo Brasa/Zinco, ícones Fluent sem emojis, 2 painéis, Git e prévia + arrastar abas para reordenar/destacar; PhotoView com recorte (`C`), rotação (`[`/`]` ou `Shift+Roda`), gravação assíncrona PNG/JPEG e botões laterais/meio do mouse; busca `text:<termo>` no `rust-search` personificando o usuário do pipe e pulando arquivos só na nuvem do OneDrive. **Falta ver:** layout de 3 linhas do Explorador em 100 % e 125 %, destacar aba, recortar e salvar `.jpg` no PhotoView e buscar `text:` em um arquivo local.
- **Vidro nativo Windows 11 (Mica / Acrylic) padrão + Liquid Glass opcional:** vidro nativo ativo por padrão (~0 MB RAM extra) com interruptor nas configurações; tema **Liquid Glass (Rust Glass)** sob demanda (só carrega GPU/wgpu quando escolhido e libera recursos + restaura captura de tela `WDA_NONE` ao voltar para Brasa/Zinco). **Falta ver:** contraste do vidro nativo na barra/menus e alternar ida e volta para Liquid Glass.
- **Limites conhecidos:** rotação no recorte do PhotoView mostra o ângulo na barra de título e aplica ao confirmar com Enter (prévia visual da caixa continua alinhada aos eixos); janelas com pintura GDI opaca (Explorer/PhotoView) exibem Mica apenas na moldura/título.

### Depois da fork.57
- **Barra (Manter acordado):** modo Always Awake portado nativamente (`awake.rs`, `SetThreadExecutionState`), com botão no rodapé das Configurações Rápidas e opção em Configurações da Barra — substitui o PowerToys Awake sem processo extra. **Falta ver:** ligar na barra real e confirmar que o monitor não apaga e o estado volta ao reiniciar.
- **Processos de fundo do Windows 11 24H2/25H2:** `guard.rs` passa a fechar `WidgetBoard.exe`, `CrossDeviceResume.exe`, `AppActions.exe` e `MicrosoftStartFeedProvider.exe` (mantendo `ShellAppRuntime.exe` para apps da Store); grupo `background` do `debloat` agora inclui `CDPSvc`, `SysMain`, templates `CDPUserSvc`/`CloudBackupRestoreSvc` e políticas `EnableCdp`/`IsResumeAllowed` (tudo reversível via `--undo background`).

### Depois da fork.56
- **Barra (Clima):** seletor de cidade refeito inline no próprio painel de uso (tema claro/escuro, atalhos de teclado e sem janela modal Win32) e busca trocada para OpenStreetMap Nominatim (suporta cidade/estado em formatos como `posse -goias`, `posse-go`, nomes com apóstrofo e CEP com ou sem hífen); previsão via Open-Meteo por coordenadas, com leitura/gravação fora da thread da janela. **Falta ver:** abrir o seletor na barra real, buscar `posse -goias` e um CEP, conferir o cursor piscando e a atualização imediata na barra após escolher a cidade, além das 6 abas juntas no painel de uso em 100 % e 125 %. **Limite:** a busca depende da API pública do Nominatim (limite de requisições por segundo) e só dispara ao apertar Enter ou clicar em Buscar.

### Depois da fork.54
- **Ponte para IA:** cada versão passa a trazer também o `winrust-mcp-linux`, para o WSL. **Falta ver:** o arquivo baixado do primeiro release que o tiver.

### Depois da fork.53
- **Barra:** cada perfil do Edge (e de outros navegadores que informam isso) aparece com o próprio ícone, também nas miniaturas; antes só o perfil fixado aparecia certo. "Fixar na barra" numa janela de perfil guarda o perfil, o ícone e a identificação dela, e não mais o comando com que o navegador foi aberto. **Falta ver:** fixar o perfil de trabalho na barra real. Numa janela recém-aberta o ícone pode levar alguns segundos para trocar. **Limite:** um perfil fixado pela barra antes desta versão não guarda a identificação e continua juntando as janelas dos outros perfis: desafixe e fixe de novo. Um site instalado como app ainda fixa o navegador inteiro.
- **Barra:** um ícone que o Windows deixa de desenhar (`DrawIconEx` falha às vezes, sem erro) é desenhado de novo na hora; antes ficava um buraco até o próximo redesenho. **Falta ver:** se o Edge parou de piscar.

### Depois da fork.52
- **Cine:** "Tamanho dos downloads" nas configurações e ícone na bandeja enquanto baixa sem janela, com pausar e sair. **Falta ver:** o ícone na barra real, do Windows e do WinRust. A nossa barra não mostra os balões de aviso, só o ícone e o texto dele.
- **Cine:** um download sem ninguém compartilhando troca de fonte sozinho (até 4), e o que falhou tem "Escolher outra fonte" no botão "…". **Falta ver:** uma temporada de verdade com um episódio sem fonte, e o mesmo na TV, cujo app precisa ser refeito com este motor.
- **Cine:** botão "Catálogo do Stremio" nos complementos, que abre o site no navegador. A lista não vem dentro do Cine: os termos do Stremio não dão essa licença.

### Depois da fork.50
- **Cine:** página de configurações (tema, Google Drive, pasta e limpeza do cache, complementos, perfis) e Downloads com filmes e séries separados, capas e temporadas.
- **Cine, depois da fork.51:** o que se baixa fica neste PC até ser apagado, também sem o Google Drive; o envio é pelo botão "…" ou automático, se ligado. **Falta ver:** enviar um filme inteiro por esse botão.
- **Falta ver na tela:** trocar a pasta do cache com filmes grandes, para outro disco e para um disco externo desligado depois.

### Depois da fork.49
- **Cine:** escolha de perfil ao abrir, janela própria de perfil, "Minha lista" pela capa, fontes ordenadas (dublado, qualidade, pessoas) com painel de confirmação, e o que já está no PC, no cache ou no Drive como fonte.
- **Player:** as setas andam 30 s; com Shift, 5 s.
- **Barra:** o clique esquerdo num app com várias janelas mostra as miniaturas; o medidor do Claude atualiza a cada minuto enquanto o Claude Code trabalha.
- **Falta ver na tela:** assistir a um filme vindo do Drive e a um já baixado, o clique na barra real, um segundo monitor e as miniaturas com toque.

### Modo eficiência no dia a dia (issue nº 4)
- **Feito:** opção na página Aceleração, desligada por padrão. A regra fica em `common/src/eco.rs` e a barra a executa. O que está freado fica em `HKCU\Software\WinRust` (`EfficiencyHeld`), para uma barra reiniciada devolver.
- **Decidido:** o que roda dentro do programa da frente (um conversor no terminal em uso) também fica de fora.
- **Falta ver na tela:** ligar a opção, ver um programa pesado entrar e sair do modo e o texto da linha no Gerenciador.
- **Limite conhecido:** se a prioridade "Baixa" for escolhida à mão num programa já freado, ele continua em eficiência até fechar. O Windows não distingue isso de quem escolheu o modo eficiência.
- **Falta medir:** o ganho real no programa em uso e o gasto da barra na versão instalada, também no notebook.

### Visual novo (Zinco claro, Brasa escuro)
- **Feito:** o desenho aprovado está nos programas: barra e painéis, explorador, Configurações, gerenciador de tarefas, mapa do disco, fotos, ferramentas, busca e instalador. Cada programa tem o seu logo (`tools/icons/make.py` gera todos).
  - **Movimento:** uma tabela só de tempos e curvas para todos, no ritmo do monitor (`common/src/motion.rs`).
  - **Explorador:** caminho clicável, trilho lateral que recolhe e tela inicial.
  - **Barra:** rosca de uso, central, calendário, ícones ocultos, volume e painel de notificações com "Não perturbe" por tempo (`usage.rs`, `volume.rs` e `notes.rs` em `plugins/topbar/src`).
  - **Configurações:** a janela da barra virou a página Barra.
- **Ao instalar:** o visual muda para automático (Zinco no modo claro, Brasa no escuro). O atual fica guardado como o modelo "Antes do novo visual".
- **Testado em área invisível:** fotos das telas e cliques nos painéis. **Falta ver na tela:** a barra inteira funcionando, 125 % e 150 %, encaixar e maximizar janelas, instalar de verdade, a página Barra mudando a barra, e o mapa do disco numa unidade real.
- **Não feito do desenho:** o painel de notificações usa um ícone genérico em vez do ícone de cada programa.

### Correções depois de instalar no notebook (fork.5)
- **Lentidão:** cada palavra e cada caixa arredondada abria o motor de desenho do zero. Agora ficam guardadas como imagem (`draw_text` e `round_box` em `common/src/text.rs`), para todos os programas. Medido no PC de mesa, por quadro: trilho do Explorador de 43 para 2 ms, Gerenciador de 80 para 10 ms, Configurações de 35 para 9 ms.
- **Gerenciador:** a leitura dos processos saiu da thread da janela (`gather.rs`). Como administrador, agora liga o privilégio que abre processos de serviço; sem a tarefa agendada, pede permissão ao Windows ao abrir.
- **Explorador:** a animação do trilho move tudo num quadro só; arquivos mostram o ícone do programa que os abre (PDF, Office).
- **Medidor do Claude:** terceiro anel com o limite semanal do Fable.
- **Busca:** a instalação encerra o programa antigo e espera o arquivo ser liberado (`copy_over` em `common/src/proc.rs`). A causa veio da leitura do código; o erro não foi reproduzido.
- **Depois da fork.5:** "Finalizar árvore" não encerra mais processos críticos do Windows; a tarefa da Busca, recusada no notebook com "Parâmetro incorreto", é criada por outro caminho (issue no GitHub, causa não confirmada).
- **Código:** formatado com rustfmt e sem avisos do Clippy; nada muda para quem usa. Ainda não está em nenhuma versão publicada (a fork.6 é anterior).
- **Depois da fork.6:** no notebook a tarefa da Busca passou a ser criada, mas o Windows recusou ligá-la ("Parâmetro incorreto"). Agora há três jeitos de ligar e, se todos falharem, a Busca roda direto até o próximo reinício e o motivo vai para o `install.log`. Ver se ela volta depois de reiniciar.
- **Depois da fork.7:** a causa do erro da Busca era a Busca antiga, que continuava rodando como sistema e ocupava o lugar da nova (confirmado no notebook, onde a Busca já funciona). O instalador agora remove as tarefas antigas e encerra essa Busca antes de instalar. Falta ver uma atualização por cima com ela rodando.
- **Falta ver no notebook:** tudo acima. O ponteiro que pisca parado não teve causa encontrada no código do WinRust.

### Depois da fork.8
- **Iniciar:** desenho novo de 664 px, com Fixados, Recomendados, Configurações e um botão de energia (`fly.rs`). O botão direito num app abre um menu no próprio painel (`pop.rs`): abrir, administrador, fixar, local do arquivo e desinstalar. Desinstalar mostra o nome do programa encontrado e só segue depois da confirmação (`common/src/uninstall.rs`). O desinstalador nunca herda o modo administrador da barra: quando precisa, ele pede.
- **Ícone do WhatsApp:** fixado pela janela, ele guardava um caminho interno da loja, sem ícone e que muda a cada atualização. Esses fixados viram o app da loja sozinhos.
- **Pesquisa:** pastas do Windows, caches, arquivos de compilação e peças internas de programas só aparecem quando não há outro resultado (`is_junk` em `common/src/search.rs`). O Iniciar também acha arquivos e páginas das Configurações.
- **Setinha:** o clique vai para o programa quando o botão é solto, não antes (causa provável do botão direito que falhava, pela leitura do código). Ícones podem ser arrastados para dentro e para fora (`traydrag.rs`).
- **Prévia das janelas:** cores do visual em uso, no lugar do fundo preto.
- **Memória:** "Outros" virou "Outros programas" e "Windows e drivers" (`usage.rs`); o Gerenciador mostra a mesma conta na página Memória. Ele também lia como zero a memória de processos protegidos, como a do Linux (WSL); agora lê pela mesma fonte da barra (`common/src/usage.rs`).
- **Busca:** os programas só aceitam a Busca criada pelo sistema ou por administrador, e só administrador muda a tarefa dela.
- **Falta ver na tela:** arrastar ícones da setinha, desinstalar um programa de verdade e a atualização da Busca por cima da fork.8.

### Depois da fork.9
- **Corrigido:** um `.bat`, `.cmd`, `.msc` ou `.cpl` aberto pela barra, inclusive um arquivo achado pela pesquisa do Iniciar, rodava com o modo administrador dela. Agora abre com os direitos normais do usuário e, se isso falhar, não abre (`program` em `common/src/launch.rs`). Um programa que exige administrador passa a pedir permissão.

### Depois da fork.10
- **Início do Windows:** barra, área de trabalho, atalhos e lançador da Busca começam em prioridade alta e voltam ao normal depois de 60 segundos (`startup` em `common/src/eco.rs`). Os três primeiros abrem ao mesmo tempo, sem um esperar o outro.
- **Programas que não abriam com o Windows:** o registro do PC de mesa mostrou o Explorer sendo encerrado antes de abrir o Tailscale, o WARP, o NVIDIA Broadcast e outros. Agora o `rs-shell` espera mais enquanto faltam programas e abre os que sobrarem. Os que exigem administrador ficam de fora, como no Windows.
- **Iniciar:** a área de clique de um app fixado é igual ao quadro que acende.
- **Tailscale:** medidor na barra, com estado, dispositivos e botão de conectar (`tailscale.rs`). A barra mantém a conexão que o serviço espera, então ele conecta sem depender do ícone dele. Desligar em Configurações, Barra.
- **Claude na barra:** sem login, ou com ele vencido, o medidor mostra "entrar" e a aba tem o botão que abre o login do Claude Code no navegador.
- **Antivírus:** o instalador tem uma ajuda que copia as pastas para a lista de exclusões. Criar a exclusão continua sendo com o usuário: o antivírus não aceita isso de outro programa.
- **Revisão do instalador (26/12):** corrigida e com testes nas partes que dá para testar sem instalar. **Falta ver num PC de verdade:** atualizar por cima da fork.46, remover Barra e Explorador juntos, encerrar a sessão durante o "Testar" e responder ao pedido de administrador com outra conta. **Fica como está:** ao remover tudo por Aplicativos instalados, o `WinRust.exe` que faz a remoção sobra em `Program Files\WinRust`, porque um programa aberto não apaga a si mesmo.
- **Explorador:** parar o mouse numa unidade da barra lateral mostra usado, total e livre.
- **Falta ver na tela:** um início do Windows de verdade com tudo isso, o login do Claude no notebook, a ajuda do antivírus no instalador e a dica da unidade.
- **Falta ver na tela:** abrir um `.bat` e o Gerenciador de Dispositivos pela barra instalada.

### Depois da fork.13
- **Pastas nos avisos:** o caminho vai com a barra no fim, e um documento só abre se existir. Sem isso, o Windows podia abrir um programa de mesmo nome ao lado.

### Depois da fork.12
- **Links nos avisos:** um aviso só abre documento ou pasta deste PC, por lista do que pode abrir (antes era uma lista do que não podia).
- **Cine:** é um módulo próprio do instalador, desmarcado por padrão, com atalho "WinRust Cine" no Iniciar; a instalação ainda não foi testada. **Falta:** o aplicativo da TV e os mesmos perfis nos dois aparelhos.
- **Cine na TV (motor pronto, sem tela):** o mesmo núcleo compila para a caixa (Android de 32 bits, 5 MB) com `plugins/cine/android.sh`. O aplicativo inicia `libcine.so conversar tv` com `HOME` na pasta dele e fala as mesmas linhas da janela do Windows; ao tocar, recebe o endereço em `open` e as legendas em `player`. Conferido no emulador de Android TV com um torrent público de verdade. **Falta:** a tela, medir na caixa, um arquivo de mais de 4 GB e baixar pela TV (ainda não há onde guardar a chave do Google lá).
- **Legendas e áudio no Player:** **Falta:** som DTS, legendas em imagem (PGS), adiantar a legenda que vem dentro do vídeo (o Windows só a entrega na hora; atrasar funciona), buscar na internet legenda para arquivo aberto fora do Cine e atraso do áudio. A sincronização foi conferida com dois filmes inteiros e 54 legendas; com pouca fala ela prefere não mexer.
- **Volume até 200% no Player (`loud.rs`, fork.46):** passou pelo motor do Windows com WAV e com MP4 em 5.1, mas sem som. **Falta ouvir** um filme acima de 100%, também em Dolby. A mudança acima de 100% deve demorar cerca de meio segundo, porque esse som é preparado antes.
- **Geração de quadros (fork.46):** legenda embutida e logotipo ficam parados. Medido com imagens de teste; o custo por quadro calculado em 1080p foi de 0,21 para 0,32 ms numa RTX 5060 Ti. **Falta ver** com um filme de verdade e o gasto no notebook. Em movimento muito rápido sobram falhas pequenas no fundo em volta das letras.
- **Barras do Player sobre a imagem:** testado só em área invisível, com mouse simulado. **Falta ver na tela:** a fluidez, e o gasto no notebook (no PC de mesa, mexendo o mouse sem parar, 7,0 % de um núcleo contra 4,7 % antes). Uma legenda arrastada junto com o filme no primeiro segundo pode não carregar.
- **Playlists no Player:** itens que apontam para outro computador ficam de fora, a não ser que a playlist esteja no mesmo lugar. Só de olhar esses itens, o Windows tentaria entrar no servidor com o login do usuário.

### Depois da fork.11
- **Apps extras (`plugins/wintools`):** Bloco de Notas, Calculadora, Registro, Eventos, Dispositivos, Discos, Player e Avisos refeitos conforme os desenhos aprovados, em todos os estilos, e agora também em português.
- **Discos:** mostra blocos no lugar da lista. Discos dinâmicos aparecem com os volumes de verdade (antes a E: aparecia com o tamanho do disco todo); neles não há redimensionar nem excluir.
- **Diferenças do desenho:** no Bloco de Notas a linha atual é marcada só pelo número; no Player a legenda fica numa faixa embaixo da imagem; em Discos não há menu Exibir.
- **Avisos de todos os programas:** com o Explorer desligado, um aviso do WhatsApp, do navegador ou do Windows Update aparece como cartão, com os botões dele, campo Responder e barra de progresso. O conteúdo vem do banco de avisos do Windows (`common/src/wpn.rs`), e o clique ou a resposta volta pelo canal que cada programa registrou (`plugins/wintools/src/toast.rs`). A central também lista todos.
  - **Limites:** programa que não registra esse canal (o Claude, por exemplo) só abre, sem botões próprios. Sem os apps extras instalados, continua o balão simples. Imagens do aviso e "Adiar" não aparecem.
  - **Falta ver na tela:** um aviso real chegando, responder no WhatsApp de verdade e o progresso de um download.
- **Testado em área invisível:** fotos nos visuais Brasa e Zinco, contas na calculadora, vídeo e áudio. **Falta ver na tela:** 125 % e 150 %, salvar e substituir no Bloco de Notas, mudar valores no Registro, tela cheia do Player e qualquer mudança real em discos ou drivers.

### Depois da fork.15
- **Barra do Windows por cima da nossa (notebook, 16/12):** o Explorer voltou a ser o shell sozinho, e a tecla Windows abria os dois menus. O que disparou ainda não se sabe. O `rs-shell` agora vigia isso (`overlay_watch`): encerra o Explorer que voltou sem ser chamado e religa o ShellAppRuntime se ele fechar. Espera se houver cópia de arquivos, Configurações do Windows ou PIN em uso, e desiste depois de 3 consertos até haver 10 minutos de calma. As pastas abertas nesse Explorer fecham junto.
- **Lista de apps:** o certificado só vale para arquivo da pasta do próprio programa, com o nome do arquivo ao lado, e um arquivo malformado não faz a leitura passar do fim.
- **Tecla Windows e tecla de captura da Logitech:** o atalho da barra ignorava teclas enviadas por outros programas, e o Logi Options+ envia "Recorte de tela" como Win+Shift+S e "Print screen" como PrtSc. Agora elas abrem a captura do WinRust (`sent_key` e `prtsc_key` em `plugins/topbar/src/run.rs`), e PrtSc é nossa também com o Explorer aberto (com Ctrl, Shift ou Alt continua do Windows). A ação "Captura de tela" do Logi Options+ não passa pelo teclado e não dá para trocar daqui. Se o Iniciar do Windows aparecer, o nosso entra no lugar (`replace_native_start`).
- **Início com o Windows:** num reinício deste PC a barra levou 24 s, com a do Windows e uma janela de comando na frente. Agora a barra sobe primeiro e sozinha (tarefa `topbar`); área de trabalho e atalhos vêm depois, e a busca após 20 s. `rs-shell` e `reshell` viraram programas sem console. O `rs-shell` esconde a barra do Windows desde o começo e a devolve se a nossa não subir em 45 s.
- **Apps por baixo da barra no início:** a trava de três correções por minuto (#312) deixava a área de trabalho errada. Enquanto o Explorer ainda vai sair, toda mudança é corrigida (`settling` na barra).
- **Cor de destaque do Windows:** segue o tema do WinRust (`plugins/topbar/src/accent.rs`); Zinco e Brasa usam o laranja. Dá para desligar nas cores da barra, e a cor de antes volta ao desligar ou desinstalar.
- **Falta ver:** o tempo real num reinício (`work-area.log` grava "a barra subiu") e se os apps abertos trocam de cor na hora.
- **Falta ver no notebook:** as duas teclas acima, e se neste Windows o Iniciar ganha o foco como `StartMenuExperienceHost`.
- **Falta ver:** o conserto do shell não foi testado numa sessão real. Procurar "explorer came back" em `%LOCALAPPDATA%\rs-shell\log.txt`.

### Explorador reorganizado (21/12/2026)
- **Feito, em `plugins/rust-explorer/src`:**
  - **Operações de arquivo** (`ops.rs`): colar, soltar, excluir, renomear e criar passam pelo mesmo lugar. Arrastar segue a mesma regra de colar e entra no Ctrl+Z.
  - **Lugares e linhas** (`place.rs`, `row.rs`): cada tipo de lugar e de linha tem nome próprio no código. Renomear um atalho não perde mais o `.lnk`.
  - **Leitura das pastas** (`listing.rs`): sai da thread da janela. A lista anterior fica na tela até a nova chegar.
  - **Comandos** (`commands.rs`): teclado, barra e menus usam a mesma lista de comandos.
  - **Segundo painel** (`panes.rs`, `strip.rs`): faz tudo o que o primeiro faz, com abas, histórico e busca próprios, e botões Copiar e Mover para o outro.
  - **Área de trabalho e janela de pastas** (`desk.rs`, `window.rs`): são duas janelas separadas; o que têm em comum fica em `list.rs`. Um `.zip` na área de trabalho abre no programa associado, em vez de trocar os ícones pelo conteúdo dele.
- **Testado em área invisível:** testes automáticos e fotos de antes e depois.
- **Falta ver na tela, na janela de pastas:** arrastar entre painéis e pastas, Enter, F2, Del, Ctrl+Z, Ctrl+W e trocar o tema com o segundo painel fechado.
- **Falta ver na tela, depois de instalar:** na área de trabalho, arrastar ícones (inclusive para uma pasta), renomear, abrir um `.zip`, trocar o papel de parede e a escala.
- **Limites que continuam:**
  - A busca, o menu da seta do caminho e copiar de dentro de um ZIP ainda rodam na thread da janela e podem prendê-la.
  - O Excluir do menu do Windows não entra no Ctrl+Z.
  - Copiar um resultado da busca fecha a busca.
  - Um caminho digitado com `/` abre, mas o Windows recusa mover arquivos a partir dele.
  - O tamanho das pastas dos dois painéis usa uma fila só.

### Correções da revisão de segurança (fork.3 e fork.4)
- **Feito:** a barra só aceita mudanças vindas da janela Configurações instalada ao lado dela, com uma chave por execução, e zerar ou apagar exige a confirmação também na barra (`order` e `is_ours` em `plugins/topbar/src/settings.rs`). As Configurações também conferem que a janela é a da barra instalada antes de falar com ela (`window` em `plugins/rust-settings/src/barra.rs`). A descrição de um programa não é mais lida além do fim da ficha dele, na barra e no gerenciador de tarefas (`units_in` em `common/src/proc.rs`).
- **Limite:** um programa já rodando na conta do usuário que consiga entrar no processo das Configurações ainda alcança essas opções.
- **Falta ver na tela:** a página Barra com os programas instalados, porque a conferência do caminho só vale na instalação.

### Gasto da barra parada
- **Medido na versão instalada (15/12/2026):** 5,3 % de um núcleo com o PC em uso: 2,6 % numa thread (pela análise, a consulta do idioma a cada 80 ms), 1,25 % em outra (a leitura da lista de notificações, 84 ms de processador a cada 4 s, pela análise) e 1,15 % na principal.
- **Feito:** o idioma só é consultado quando o teclado muda (no chinês, sempre); a lista de notificações só é lida depois que o Windows grava no banco delas, e uma vez por minuto; a posição da ilha do OpenBot vem numa pergunta só.
- **Falta:** medir a versão nova depois de instalada. A meta é menos de 1 %.

### Abrir pastas com atalhos e rolar a lista (rust-explorer)
- **Causa:** o ícone de cada atalho ou programa era lido do disco durante o desenho da lista (0,7 s numa Área de Trabalho com 31 atalhos), e cada texto era redesenhado do zero a cada passo da rolagem (uns 45 ms por tela).
- **Feito:** os ícones próprios são lidos em outra thread; até chegarem aparece o ícone do tipo, e nas próximas vezes o que já foi lido (`icon_now` e `start_icons` em `plugins/rust-explorer/src/main.rs`). Os textos das linhas ficam guardados como imagem, até 12 MB (`draw_text_kept` em `common/src/text.rs`): uns 5 ms por tela.
- **Falta ver na tela:** ícones trocando depois de abrir a pasta, rolagem e os ícones da área de trabalho ao iniciar.

### Botão direito rápido no explorador
- **Causa da lentidão:** o Windows espera um programa auxiliar de cada app que põe item no menu (Copilot, Acrobat, OneDrive). Eram uns 2 segundos por clique com a janela congelada, porque os auxiliares fecham depois de poucos segundos sem uso.
- **Feito:** o menu abre na hora com os itens comuns e os do WinRust. Os itens dos outros programas (WinRAR, OneDrive, Kaspersky, Enviar para, Compartilhar) ficam em **Mais opções**, montados em outra thread enquanto o menu já está aberto. Shift + botão direito abre o menu inteiro de uma vez, como antes (e com a espera). Código: `sh::quick` e `sh::Full` em `plugins/rust-explorer/src/main.rs`. Vale também para a área de trabalho.
- **Testado sem janela:** abrir, fechar antes de terminar de carregar e escolher um item do Windows. **Falta ver na tela:** o submenu Mais opções, WinRAR e Enviar para dentro dele, Abrir com e Propriedades.

### Correções da revisão de código (15/12/2026)
- **Feito:** "Extrair aqui" de dentro de um ZIP repassa a marca da internet; cores e ícones da bandeja voltam mesmo ao padrão; pasta recente em unidade de rede desligada não trava a janela; interruptores por app em Notificações; letras das Configurações ao mudar de monitor com outra escala; entalhe só segue o OpenBot da tela principal; abrir um Recomendado não trava a barra; grade de fixados vazia depois de desafixar; selo no app errado; sobras da versão oficial (`purge.exe`, `*.exe.old`) saem na instalação; cinco ajustes na ponte `winrust-mcp`.
- **Falta ver na tela:** os interruptores de Notificações, a troca de monitor com escalas diferentes e os Recomendados.

### Git no explorador (rust-explorer)
- **Feito:** usa o git que já está instalado (no Windows ou dentro da distribuição do WSL). Código: `plugins/rust-explorer/src/git.rs`.
  - Barra de status: ramo, commits a enviar/receber e quantos arquivos mudaram. Clicar ali abre o menu do Git.
  - Lista: cor e letra por arquivo (verde pronto para o commit, amarelo alterado, azul novo, vermelho conflito). Só na visão de detalhes.
  - Menu da pasta > Git: commit, preparar tudo, pull, push, fetch, histórico, página do repositório, trocar de ramo. Menu do arquivo: alterações, histórico, preparar ou tirar do commit.
  - No WSL, commit e histórico abrem num terminal, porque as janelas do Git do Windows não abrem repositórios do Linux.
- **Segurança:** o Git vem **desligado** e só roda onde você ligar: clique em "Git desligado aqui" na barra de status, ou menu da pasta > Git. Dá para ligar num repositório só ou em tudo dentro de uma pasta (a de cima, por exemplo `D:\Dev`). Sem isso o explorador só vê que existe um `.git`, sem chamar o Git. Motivo: os arquivos de um repositório conseguem fazer até um `git status` rodar programa, de mais jeitos do que dá para listar.
  - Ligar uma pasta inteira não vale para repositório com a marca de baixado da internet, nem para submódulos e worktrees: esses precisam ser ligados um a um.
  - Nos ligados ainda valem as checagens de antes: configuração conferida fora do repositório, repositórios aninhados e submódulos conferidos, nada é baixado sozinho. Ficam sem Git os que têm `[include]` na própria configuração, os feitos com `git clone --shared` ou `--reference` e os de pastas de rede. Com mais de 20 mil pastas novas, os arquivos novos deixam de ser marcados.
  - A lista fica em `%APPDATA%\rust-explorer\git-folders.txt`.
- **Testado:** repositório com armadilhas e repositório de verdade no Ubuntu. **Falta ver na tela:** cores, menus, commit, pull, push e troca de ramo.

### Ícones de código e pastas recentes no explorador
- **Feito:** ícones do Material Icon Theme (os do VS Code, licença MIT em `plugins/rust-explorer/icons/LICENSE`) para arquivos de código e do Git (`src/icons.rs`; `icons/convert.py` gera os dados), com liga e desliga no menu da pasta. Seção **Recentes** na barra lateral (`src/recents.rs`): as 6 últimas pastas em que você ficou 3 segundos ou mais, sem repetir as fixadas. O botão direito tira uma ou limpa tudo. Respeita "Mostrar itens abertos recentemente" do Windows.
- **Falta ver na tela.**

### Painel de visualização no explorador (rust-explorer)
- **Feito:** ao selecionar um arquivo que dá para mostrar, abre um painel à direita da lista com a prévia, o tipo, o tamanho e a data. Fecha e abre com Alt+P, com o X dele ou no menu da pasta. A largura muda arrastando a borda e fica guardada. Código: `plugins/rust-explorer/src/pane.rs`.
  - Imagens e vídeos: miniatura grande do Windows (o vídeo não toca, mostra um quadro).
  - PDF, Office, código e texto: o visualizador que o Windows tem para o tipo (o mesmo do Explorer), sempre em outro processo. Sem visualizador, texto simples aparece direto.
  - Arquivo baixado da internet só vai para o visualizador depois de um clique no painel, como no Explorer. Vale também para pastas de rede de fora e para o que sai de um ZIP ou 7z baixado: a extração agora repassa a marca do arquivo (`src/zone.rs`). Arquivo só na nuvem não é baixado.
  - Antes de apagar, mover ou renomear, o visualizador é solto para o arquivo não ficar preso.
- **Testado em janela invisível:** PDF, código, CSV, Word, texto e imagem. O Word fica um tempo na memória, escondido, depois da prévia; é ele que decide quando sai, e a prévia seguinte usa o mesmo.
- **Falta ver na tela:** o painel dentro da janela de verdade: abrir ao selecionar, arrastar a borda, Alt+P, setas do teclado trocando de arquivo, apagar e renomear com a prévia aberta.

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

### Outros usos de IFEO: removidos
- **Feito:** o WinRust não grava mais nenhum "Debugger" de IFEO. O instalador apaga os que ele mesmo tinha gravado.
  - **Busca:** o bloqueio do SearchHost por IFEO nem funcionava (o Windows inicia esse app por outro caminho). Quem fecha a busca do Windows continua sendo o rs-launcher, agora guiado por `HKLM\SOFTWARE\WinRust\search`.
  - **Bloqueio do shell no rtaskmgr** (opcional, vem desligado): o botão só grava `HKLM\SOFTWARE\WinRust\rtaskmgr\ShellBlock`, e a barra fecha esses processos quando aparecem (a cada 3 s).
  - **wintools:** não substitui mais os programas do Windows. Digitar notepad, calc, regedit, eventvwr, devmgmt.msc ou diskmgmt.msc no Executar ou na busca abre a versão do WinRust. Os atalhos no Iniciar e o "Abrir com" continuam.
  - **Ctrl+Shift+Esc:** com o rtaskmgr instalado, a barra abre o gerenciador do WinRust (pelo teclado, sem IFEO).
- **O que muda:** um programa que chame `notepad.exe` direto (por exemplo, "Editar" num menu) abre o Bloco de Notas do Windows.
- **Falta ver na tela.**

### Widget "Limites do Claude"
- **Visto na tela:** funciona. O visual novo falta ver na tela.
- **Feito:** a chave em Configurações da barra > Widgets mostra `Claude 5h 12% · 7d 49%` com o login do Claude Code. Consulta a cada 3 min, ao abrir o painel e quando uma janela renova; respeita o pedido de pausa do serviço (429) e nunca renova o token. O ChatGPT tem o mesmo, pelo Codex. **Falta:** ver na tela com o login de verdade dos dois.
- **Limite:** o endereço de uso (`/api/oauth/usage`) não é documentado e pode mudar.

### Barra com admin gravando em `%LOCALAPPDATA%\WinRust`
- **Achado na revisão de segurança:** a barra roda como admin e grava nessa pasta, que é do usuário. Um programa sem admin poderia trocar a pasta por uma junção para uma pasta do sistema e fazer a barra gravar lá.
- **Feito:** o papel de parede do dia baixa e grava num processo separado sem admin (`topbar --daily-wallpaper`).
- **Falta:** os logs (`peek.log`, `work-area.log`) e os arquivos de opção da barra usam a mesma pasta sem essa checagem. A saída melhor é gravar com o token normal do usuário, ou fazer a barra rodar sem admin.

### Módulos nas Configurações
- **Feito:** a página "Módulos do WinRust" liga e desliga cada programa do instalador, mostra a versão de cada um, verifica e baixa atualizações. Quem instala e remove é o instalador guardado em Program Files, com o pedido de administrador (`plugins/rust-settings/src/modules.rs`, lista em `common/src/modules.rs`). A versão só aparece depois da primeira atualização feita com ela. **Falta usar com o instalador de verdade.**

## A fazer

### Selos de notificação
- **Feito:** o ícone de cada app mostra o selo que o próprio app manda para a barra (o WhatsApp põe as mensagens não lidas), como no Windows: um número até "99+" ou um ponto. A barra lê, só para leitura, o banco onde o Windows guarda esses selos (`wpndatabase.db`). Desde 15/12/2026 ela percebe a mudança em até 0,25 s (antes, até 4 s).
- **Falta:** selos que programas comuns, fora da Loja, desenham sobre o próprio ícone (`SetOverlayIcon`) não passam por esse banco e ainda não aparecem.
- **Visto na tela:** a versão anterior funcionou (WhatsApp 95). **Falta ver na tela** o desenho novo.
- **Limite:** só apps da Store mandam selo assim. Apps comuns que usam `SetOverlayIcon` falam com a barra do Explorer e ainda não aparecem.

### Mostrar a janela ao passar o mouse na miniatura (peek)
- **Feito:** com o mouse parado 0,3 s numa miniatura, a tela escurece e a janela aparece no lugar dela, nítida, com entrada e saída suaves. Passar para outra miniatura troca na hora; sair ou clicar desfaz. É desenho próprio (`mod peek` em `plugins/topbar/src/thumbs.rs`): um véu preto e a miniatura viva do DWM em tamanho real. O efeito de vidro do Windows saiu.
- **Falta ver na tela.** Janelas minimizadas e as que proíbem captura não aparecem.

### Apps instalados (Configurações > Apps)
- **Feito:** ícone, o que o app faz, tamanho e data na lista. Ao clicar: quem instalou, fabricante, versão, pasta, certificado e desinstalar. Ordena por nome, data ou tamanho. Ícones, certificados e tamanhos são lidos em outra thread (`progs.rs`).
- **Limites:** o Windows só guarda se foi instalado para um usuário ou para todos, não o nome de quem rodou o instalador. O certificado é conferido sem internet, então uma revogação recente não aparece. Assinatura em catálogo à parte (alguns drivers) aparece como "O arquivo não tem certificado".
- **Conferido neste PC:** de 109 programas, 86 com ícone, 85 com descrição e 86 com certificado válido.

### Fundo preto no pedido de confirmação (UAC): sem conserto seguro
- **Causa provada:** o `consent.exe` pede o papel de parede à "janela do shell" (`GetShellWindow`, mensagem 0x34). Sem o Explorer, essa janela é do `ShellAppRuntime.exe`, que não responde, e o Windows pinta de preto. A apresentação de slides, a cor de fundo e a opção de transparência não têm relação.
- **Por que não dá para responder no lugar dele:** o Windows só libera essa vaga quando a janela dona é destruída (`SetShellWindow(0)` falha até para o dono). Pelo código do `ShellAppRuntime`, se a vaga já estiver ocupada, a janela dele não é criada; os apps da Loja (WhatsApp, Calculadora) dependem dele.
- **Saída que existe:** manter o Explorer como shell por baixo (`ReplaceExplorer` desligado). Ele responde ao pedido, mas gasta mais memória.
- **Não é solução:** desligar `PromptOnSecureDesktop` tira a proteção da área segura.

### Papel de parede do dia
- **Feito:** o Destaque do Windows parou em 30/08 (quem roda ele é o Explorer). A barra agora tem "Uma imagem nova todo dia" em Configurações da barra > Widgets > Papel de parede. Ela usa a imagem do dia do Bing, guarda as últimas 7 em `%LOCALAPPDATA%\WinRust\daily` e troca o papel de parede sozinha. Ligar isso também tira a apresentação de slides.

### Menu Iniciar como hub
- **Feito:** sem nada digitado, o Iniciar mostra **Fixados** em grade (6 × 2, a rolagem troca a página) e **Recomendados** (os 6 arquivos abertos por último, da pasta Recentes, com "há 5 min"). O botão **Todos os apps ›** leva à lista de todos os apps em ordem, com a loja de mods e "‹ Voltar". Ao digitar, a busca funciona como antes. Se "Mostrar itens abertos recentemente" estiver desligado no Windows, os Recomendados não aparecem.
- **Falta ver na tela.**

### Escala e nitidez em todos os apps
- **Feito:**
  - O texto está em DirectWrite (`common/src/text.rs`) e os cantos estão lisos.
  - Configurações, Fotos e WizTree seguem a escala de cada monitor: `winrust_common::dpi_per_monitor` e `dpi_changed` refazem as fontes e o tamanho ao mudar de monitor.
- **Falta, só com mais de um monitor de escalas diferentes** (o PC tem um só, 1920×1080 a 100 %):
  - A barra, o gerenciador de tarefas, o wintools e o instalador ainda usam a escala do sistema.
  - Na barra, cada monitor tem a sua barra, mas a escala é uma só para todas.
- **Rótulos da área de trabalho:** usam GDI+ suavizado numa camada transparente. Passar para DirectWrite exige tratar o canal de transparência; ainda não feito.

### Atualização automática da versão oficial
- **Conferido:** já está desligada. O fork não tem atualizador, e ao instalar apaga a tarefa `WinRust-update` do original, que rodava como SYSTEM. No PC ela não existe.

## Resíduos no PC do usuário (não precisam de código)
- **Backup antigo do DoSvc:** a instalação anterior deixou os valores `DoSvc=2` e `DoSvcState=4` em `HKLM\SOFTWARE\plugin-launcher\rust-explorer`. Eles são inofensivos: ao desinstalar, restauram o valor que o serviço já tem. A versão nova não grava mais esses valores quando o Windows recusa a mudança.
- **Arquivos antigos em `C:\ProgramData\WinRust`:** os de estilo, cores, tamanhos e idioma passam a valer só como origem da cópia para `%LOCALAPPDATA%\WinRust`. Podem ser apagados depois que a versão nova rodar uma vez.

## Descartado
- **Ferramenta própria de print:** o usuário prefere a que já vem no WinRust (PrtSc na barra, `plugins/topbar/src/clip.rs`).
