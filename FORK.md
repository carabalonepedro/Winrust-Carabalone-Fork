# WinRust - Carabalone Fork

Base: [Lemxy/WinRust](https://github.com/Lemxy/WinRust) v0.8.3 (commit `544e8c9`), licença MIT OR Apache-2.0. Os arquivos de licença
e os créditos originais continuam aqui. Este fork não é do autor original nem tem o apoio dele: não peça suporte lá por esta versão.

## O que mudou

| Assunto | Original | Neste fork |
|---|---|---|
| Atualização automática | Tarefa diária como SYSTEM baixa e instala sozinha | Removida. Atualizar = compilar e instalar de novo |
| Ponto de restauração | Se falhasse, a instalação seguia | Criado a cada instalação e conferido na lista do Windows; se a Proteção do Sistema estiver desligada, o instalador a liga. Sem ele, componentes que alteram o Windows não são instalados |
| Atualizar pela janela do instalador | Só os programas principais; Acessórios e avulsos ficavam na versão velha | Todos os instalados, também quando a opção Recomendada acrescenta algum |
| Falha no meio da troca de um programa | A Barra e o Explorador ficavam fechados até o próximo login; disco cheio cortava o exe | O arquivo novo é gravado ao lado antes de tomar o lugar do velho, e o que estava aberto volta a abrir |
| Bloco de Notas com texto não salvo | Fechado ao atualizar ou remover os Acessórios | Continua aberto ao atualizar; a remoção pede para salvar antes |
| `purge` (remoção irreversível de apps) | Incluído | Removido |
| Exclusões do Defender e desligar VBS | Opcionais | Não podem mais ser ligadas. Desfazer continua funcionando |
| Tela preta ao sair ou desinstalar (#498) | `ShellAppRuntime.exe` ficava dono da área de trabalho | É encerrado antes de o Explorer voltar |
| `curve25519-dalek` (RUSTSEC-2026-0620) | 4.1.3 | Atualizado com `ed25519-dalek` 3 |
| Ícone do OneDrive | Escondido por padrão | Visível por padrão |
| OneDrive no explorador | Uma conta; pastas contavam 0 bytes | Todas as contas; tamanho certo; "só na nuvem" na coluna Tipo |
| OneDrive em debloat, "atualizador único" e perfil Jogo | Atualização desligada, sincronização fechada | Não é mais tocado |
| Prévia no explorador | Imagem perto do ponteiro | Também um painel à direita (Alt+P) com imagem, vídeo, PDF, Office e texto, pelos visualizadores do Windows |
| Git no explorador | Nada | Ramo, estado de cada arquivo e ações no menu, no Windows e no WSL. Desligado até você ligar na pasta |
| Ícones de código | Os do Windows | Os do Material Icon Theme (licença MIT): linguagens, ferramentas e Git |
| Dois painéis no explorador | Nada | Lado a lado, cada um com abas, histórico e busca próprios, e botões para copiar ou mover ao outro |
| Desfazer no explorador | Nada | Ctrl+Z e Ctrl+Y para colar, arrastar, excluir para a Lixeira, renomear e criar |
| Pastas lentas no explorador | A janela esperava a leitura | A leitura roda em segundo plano, e a lista anterior fica até a nova chegar |
| Pastas recentes | Nada | Seção na barra lateral |
| Marca "veio da internet" | Perdida ao extrair ZIP/7z | Repassada aos arquivos extraídos |
| WSL | Distros no painel lateral | Também: "Abrir no Linux (WSL)", terminal na própria distro, VS Code no lado Linux, `wsl` no Executar |
| Visual | Estilo de cada programa | Zinco (claro) e Brasa (escuro) em todos, com os mesmos tempos de animação e um logo por programa |
| Apps instalados (Configurações) | Nome e tamanho | Ícone, o que faz, data, quem instalou, fabricante, tamanho, pasta e certificado (conferido sem internet) |
| Janela ao passar o mouse na miniatura | Efeito de vidro do Windows | Tela escurecida com a janela nítida no lugar dela |
| Notificações | Só os avisos | Painel por dia e programa, com "Não perturbe" por tempo |
| IA | Nada | `winrust-mcp`, abaixo |

## winrust-mcp: ponte local para IA

Servidor MCP por stdin/stdout, só de leitura. Não é instalado pelo WinRust: só roda quando o cliente de IA o inicia.
Ferramentas: `roots`, `list_dir`, `read_file`, `find_files`, `search_text`, `disk_usage`, `request_access`.

**Velocidade.** `find_files` usa o índice do WinRust (componente rust-search) quando ele está instalado; sem ele, percorre as pastas.
`search_text` lê em paralelo. As duas pulam `node_modules`, `target`, `venv` e `__pycache__`, a menos que a busca comece dentro de uma delas.

**Pastas.** Nada é visível até você indicar com `--root`. São recusados: a unidade inteira, a pasta inteira do usuário, pastas do sistema,
rede e caminhos de dispositivo. Dentro de uma pasta liberada continuam escondidos: nomes que começam com ponto (`.ssh`, `.env`, `.git`),
`AppData`, Cofre Pessoal, chaves, certificados, cofres de senha, nomes com credential/secret/password/senha, e links que saem da pasta.
A lista é por **nome**: um segredo dentro de um arquivo de nome comum será lido. Libere só pastas de projeto.

**Pedir outra pasta.** Com `request_access`, a IA pede mais uma pasta e o Windows mostra uma janela com o caminho e o motivo. Só o usuário
responde, e "Não" é o padrão. A IA continua trabalhando enquanto isso. O "Sim" vale até a sessão acabar e não é gravado. Há no máximo uma
janela por vez e cinco por sessão, e uma pasta negada não é pedida de novo. Pastas protegidas são recusadas sem perguntar. No WSL a janela é
mostrada pela versão Windows, indicada em `--approver`.

**Processo.**

| | Windows | Linux / WSL |
|---|---|---|
| Rede | O programa não tem código de rede (só importa kernel32, user32, ntdll, bcryptprimitives) | Sockets bloqueados pelo kernel (seccomp) |
| Iniciar programas | Bloqueado pelo Windows | Bloqueado pelo kernel |
| Ler fora das pastas | Bloqueado pelo programa | Bloqueado pelo programa e pelo kernel (Landlock) |
| Gravar | Não existe ferramenta para isso | Bloqueado pelo kernel |

Se o bloqueio não puder ser ativado, o servidor não inicia. Confira na sua máquina com `winrust-mcp --self-test --root <pasta>`.

**O que isto não cobre.** O texto lido é entregue ao cliente de IA, que o envia ao provedor do modelo. E a ponte limita só a si mesma: as outras
ferramentas do cliente (terminal, edição) seguem as permissões dele.

**OneDrive.** Pastas do OneDrive podem ser `--root`. Arquivos que estão só na nuvem aparecem com `cloud_only` e nunca são baixados.

### Configurar no Claude Code

Windows:

```powershell
claude mcp add winrust -- C:\caminho\winrust-mcp.exe --root C:\caminho\do\projeto
```

Claude rodando dentro do WSL (copie `winrust-mcp-linux` para `~/.local/bin/winrust-mcp` e dê `chmod +x`):

```bash
claude mcp add winrust -- ~/.local/bin/winrust-mcp --approver /mnt/c/caminho/winrust-mcp.exe --root ~/projeto
```

Claude rodando no Windows, lendo um projeto do WSL:

```powershell
claude mcp add winrust-wsl -- wsl.exe -d Ubuntu -e /home/USUARIO/.local/bin/winrust-mcp --approver /mnt/c/caminho/winrust-mcp.exe --root /home/USUARIO/projeto
```

Cada lado serve só os próprios arquivos: a versão Linux recusa `/mnt/c` e a versão Windows recusa `\\wsl.localhost`.

## Compilar

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build-all.ps1
```

```powershell
cargo build --release -p winrust-mcp
```

```powershell
rustup target add x86_64-unknown-linux-musl
```

```powershell
$env:CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER='rust-lld'; cargo build --release -p winrust-mcp --target x86_64-unknown-linux-musl
```

Use um caminho curto (por exemplo `C:\src\WinRust`): o linker da Microsoft falha em caminhos muito longos.

## Limites

O executável não tem assinatura digital: SmartScreen e antivírus podem alertar. Teste primeiro em uma máquina virtual.

## Correções de 14/12 (depois da primeira instalação)

- **Área de trabalho caindo em loop:** o painel `rust-explorer --desktop` fechava com "RefCell already mutably borrowed" a cada ~9 s. Pedir um ícone ao shell durante o desenho processa mensagens, e um `WM_PAINT` chegava no meio. Agora o que chega durante o desenho é anotado e feito ao fim dele.
- **DoSvc: Acesso negado:** o Windows protege esse serviço até de administradores. Agora uma recusa deixa o serviço como está, sem aviso, e não sobra backup de uma mudança que não aconteceu.
- **Menu da barra cortando texto em português:** a largura agora acompanha o item mais longo, com o atalho.
- **Nomes sobrepostos na grade de pastas:** a altura da linha agora comporta duas linhas de nome.
- **Texto mais nítido:** todos os programas desenham texto com DirectWrite (`winrust_common::text::draw_text`), como o Windows 11, em vez do GDI, que encaixa cada letra na grade de pixels. Se o DirectWrite falhar, o GDI desenha. As listas do próprio Windows (como a de arquivos) continuam com GDI.
- **Tema que não mudava:** a barra roda com privilégio de administrador pela tarefa agendada e sem ele quando o reshell a reinicia. Os arquivos de configuração em `%ProgramData%\WinRust`, criados pela versão elevada, não podiam ser gravados pela outra, e o tema voltava ao anterior em 1 s. As configurações compartilhadas (estilo, cores, tamanhos, idioma) agora ficam em `%LOCALAPPDATA%\WinRust`, que só o próprio usuário grava, elevado ou não. Na primeira leitura, o valor salvo no local antigo é copiado para o novo.
- **Cantos lisos:** os painéis da barra (Iniciar, bandeja, dicas, miniaturas, Alt+Tab) usam o arredondamento do Windows 11, feito pelo DWM, em vez de uma região de janela, que corta em degraus. No Windows 10 a região continua. Botões e destaques arredondados dentro dos programas são desenhados com Direct2D (`text::round_rect`), com bordas suavizadas. Texto e caixas novos preservam a transparência da imagem como o GDI, então as janelas em camadas não mudam.
- **Ponte de IA e links para a rede:** um atalho ou junção apontando para `\\servidor\pasta` fazia o Windows se conectar ao servidor e enviar o hash NTLM do usuário só de resolver o caminho. Agora nenhum caminho é resolvido sem antes conferir, sem segui-los, que todos os links do caminho ficam em discos locais.
- **Ilha junto com a do OpenBot:** com o modo entalhe, o entalhe emoldura a ilha flutuante do OpenBot (lida pela acessibilidade do Windows, sem enviar nada a ele), segue o tamanho dela e abre por cima quando o usuário interage com o WinRust.
- **Ponte de IA, `..` em links:** o `..` de um alvo de link é resolvido pelo nome, como o Windows faz, e um link que não pode ser lido é recusado.
- **Notificações sem piscar:** a página própria Notificações no rust-settings substitui a do Windows, que exigia emprestar o Explorer como shell.
- **Blocos das configurações rápidas:** um nome longo ("Economia de energia") usa um tamanho menor ou duas linhas, medido com a mesma fonte do desenho.
- **Janelas maximizadas:** ao reajustar uma após mudança da área de trabalho, a barra força o recálculo da moldura; as mudanças vão para `%LOCALAPPDATA%\WinRust\work-area.log`.
- **rtaskmgr não substitui mais o Gerenciador de Tarefas:** o redirecionamento por IFEO `Debugger` foi removido porque antivírus o detectam como trojan (Kaspersky: `HEUR:Trojan.Multi.Ifeodeb.a`). O rtaskmgr fica no menu Iniciar, e o Ctrl+Shift+Esc abre o Gerenciador do Windows. Atualizar ou desinstalar apaga o redirecionamento de versões anteriores.
- **Texto sem cortes embaixo:** numa linha mais baixa que a fonte (11 px numa faixa de 14 px), a caixa cresce até a altura da linha do DirectWrite. Antes, a perna do "g" e o acento do "É" eram cortados.
- **Selos dos apps:** o ícone de cada app mostra o selo que ele manda para a barra (as mensagens não lidas do WhatsApp), lido de onde o Windows guarda esses selos.
- **Clique num programa com várias janelas:** o botão esquerdo mostra as miniaturas lado a lado, como no Windows; o menu fica no botão direito. Dá para voltar ao menu nas configurações da barra.
- **Prévia da janela (peek):** com o mouse parado numa miniatura, a janela aparece na tela e as outras ficam transparentes.
- **Widget Limites do Claude:** mostra o uso dos limites de 5 horas e semanal com o login do Claude Code, sem novo login. Pergunta a cada minuto enquanto o Claude Code trabalha neste PC e a cada 3 minutos no resto do tempo, ao abrir o painel e logo depois que uma janela renova; se o serviço pede uma pausa, espera. Quando os números não são de agora, o painel diz a hora deles e o motivo.
- **Widget Limites do ChatGPT:** o mesmo para o plano do ChatGPT, com os números do Codex instalado no PC (`codex app-server`) e o login dele, que o WinRust não lê. A barra roda como administrador e por isso não abre o Codex: quem pergunta é um processo à parte, com os direitos normais do usuário.
- **Iniciar como hub:** Fixados em grade, Recomendados (arquivos recentes) e Todos os apps, como no Windows 11.
- **Escala por monitor:** Configurações, Fotos e WizTree ficam nítidos ao mudar para um monitor com outra escala.
- **Sem IFEO:** busca, wintools e o bloqueio do shell do rtaskmgr não usam mais "Debugger" de IFEO (o antivírus marca). Ctrl+Shift+Esc abre o gerenciador do WinRust pela barra.
- **Papel de parede do dia:** a imagem do dia do Bing vira o papel de parede todo dia, no lugar do Destaque do Windows (que precisa do Explorer).
- **Apps extras refeitos:** Bloco de Notas, Calculadora, Registro, Eventos, Dispositivos, Discos, Player e Avisos (`plugins/wintools`) seguem o desenho do fork em todos os estilos e falam português.
- **Barras do Player:** a imagem ocupa a janela toda, e a barra e as colunas ficam por cima dela, escuras e translúcidas. Aparecem ao mexer o mouse ou usar as setas e somem 1,6 segundo depois; com uma coluna aberta, 3,5 segundos, e ela fica enquanto o mouse estiver em cima. Vale na janela e na tela cheia. O Player é sempre escuro. Setas para os lados pulam 30 segundos (5 com Shift); para cima e para baixo mudam o volume, que vai até 200%: acima de 100% (a marca no meio do controle) o próprio Player amplifica o som, e um limitador segura os picos para não estourar.
- **Filtros do Player** (tecla I), todos opcionais e desligados de início: geração de quadros 2×, 3×, 4× ou até a taxa do monitor (cálculo próprio na placa de vídeo, não é o DLSS; só o filme se move: a barra, as legendas do Player e o que está parado dentro da imagem, como legenda embutida e logotipo, ficam no lugar), super resolução RTX (do driver da NVIDIA, só em placas RTX; à escolha: até o tamanho da tela, 1:1 só limpando, como o DLAA, ou o dobro da tela reduzido depois), tirar ruído, nitidez, suavizar faixas, brilho, contraste, saturação, calor e gama. O Player agora desenha o vídeo por Direct3D 11.
- **Janela Acessórios:** abrir `wintools.exe` sem dizer a ferramenta mostra os oito programas para escolher, em vez de um aviso.
- **Endereços no Player** (Ctrl+U): toca vídeo de um endereço http ou https, inclusive HLS (`.m3u8`), listas `.m3u` com endereços e o que o Stremio entrega a um player externo. O endereço pode trazer uma chave, então o Player não o grava: um filme da internet não volta de onde parou, a não ser o que veio do Cine, lembrado pelo título. A exceção é "Salvar a lista…", que guarda os endereços inteiros.
- **Cine** (`winrust-cine.exe`, um programa à parte, instalado só se você marcar no instalador; quem já o usava dentro dos Acessórios continua com ele ao atualizar): catálogo de filmes e séries com capas, nota do IMDb, busca, temporadas e "Onde assistir". Ao lado ficam as listas (populares, por ano, em destaque e as dos complementos) e os gêneros ou anos de cada uma; rolar até o fim traz mais títulos. O catálogo é o do Stremio; quem diz onde assistir são os complementos que o usuário adiciona pelo endereço. Torrent e endereço direto abrem no Player; serviços por assinatura abrem no site deles. O que se assiste por torrent fica 5 dias neste PC (em `%LOCALAPPDATA%\WinRust\cine\filmes` ou na pasta escolhida, até 40 GB no total e sem deixar o disco com menos de 10 GB livres): reabrir não baixa de novo e o Player continua de onde parou. O trabalho é feito pelo `cine.exe` (`plugins/cine`, projeto à parte), que não tem janela e nunca conta à tela os endereços com a chave do usuário.
- **Perfil "Jogo" do Gerenciador e limpeza automática de memória:** só agem com um jogo em tela inteira na frente, não mudam mais a prioridade dos programas e devolvem tudo quando o jogo sai da frente.
- **Perfis no Cine:** até 8 pessoas, sem senha. Cada uma tem "Continuar assistindo", "Minha lista", os episódios vistos e a última fonte usada; ao terminar um episódio, a série passa para o próximo. O Cine pergunta quem está assistindo toda vez que abre. Nome, cor e rosto (letra, sorriso, robô, panda, fantasma e outros) são escolhidos numa janela só dele, com prévia. O "+" na capa põe o título em "Minha lista". Tudo fica só neste PC, em `perfis.json`.
- **Desinstalar e o Cine:** o instalador não apaga nada em `%LOCALAPPDATA%\WinRust\cine` (filmes guardados, downloads ainda não enviados, perfis e o acesso cifrado ao Google Drive); ele só avisa no registro onde a pasta fica. Quem não quiser mais pode apagá-la.
- **Escolher a fonte no Cine:** clicar numa fonte só a seleciona; ao lado aparecem áudio, tamanho, quantas pessoas compartilham e o arquivo, com os botões "Assistir" e "Baixar" (Enter e clique duplo também assistem). A primeira é a recomendada: o arquivo que você já tem (neste PC ou no Google Drive), depois a fonte usada da última vez, a dublada em português, a de 1080p ou mais e a com mais gente compartilhando. Gravação de cinema e torrent quase sem ninguém vão para o fim. A sinopse, a direção e o elenco têm um lugar próprio.
- **Baixar no Cine:** o botão "Baixar" (ou a tecla D) baixa o filme ou o episódio, e "Baixar temporada" usa a mesma fonte em todos os episódios. "Downloads" separa filmes e séries em capas, cada uma com o seu estado; a série abre numa página com as temporadas e diz quais estão completas. Baixa um de cada vez, com pausa enquanto se assiste a outro filme, e segue com a janela fechada até acabar; clicar num filme ou episódio abre o título para assistir. Os arquivos saem com os nomes da biblioteca (`Filmes/Título (Ano).mkv`, `Séries/Nome (Ano)/Temporada 01/Nome S01E02.mkv`) em `%LOCALAPPDATA%\WinRust\cine\enviar` (ou na pasta escolhida). O que se baixa assim fica neste PC até o usuário apagar: não conta no limite do cache, não some em 5 dias e não precisa do Google Drive. Um arquivo apagado à mão sai da lista. Para apagar vários de uma vez, "Selecionar" marca filmes, séries, temporadas ou episódios soltos (Ctrl+A marca tudo, Esc cancela); o nome da temporada tem o seu próprio botão, e a página da série tem "Apagar série". O que já está no Drive só sai da lista. Na TV, que tem pouco espaço, o download continua indo sempre para o Drive.
- **Troca de fonte sozinha:** se em 2 minutos ninguém mandar nada (15, se já houver uma parte aqui), ou se a fonte não tiver o episódio, o Cine passa para outra parecida: primeiro do mesmo complemento, dublada se a escolhida era dublada, e sem ficar muito maior. Depois de 4 fontes sem resultado o download para e os outros continuam; no botão "…" dá para tentar de novo ou escolher outra fonte. Sem internet nada é trocado nem conta como falha.
- **Tamanho dos downloads** (configurações do Cine): "Melhor imagem" põe primeiro a fonte mais compartilhada; "Equilibrado", o padrão, prefere o arquivo leve entre os de mesma resolução e dublagem, sem descer para os que perdem muita imagem; "Economizar" faz o mesmo até 1080p. Vale para a ordem das fontes, "Baixar temporada" e a troca automática. AV1 fica sempre por último, porque muitas TVs não abrem.
- **Cine na bandeja:** fechar a janela com downloads andando deixa um ícone perto do relógio, com o progresso ao passar o mouse. O clique abre o Cine; o botão direito também pausa, continua e sai. Quando tudo termina, avisa e sai sozinho. "Pausar" existe também na página Downloads, e a pausa acaba ao fechar o Cine de vez.
- **Catálogo do Stremio:** botão na página de complementos que abre `addons.stremio.com` no navegador; o endereço copiado de lá entra em "Adicionar".
- **Configurações do Cine** (a engrenagem): tema claro, escuro ou automático só para o Cine, Google Drive, pasta do cache, complementos e perfis. A pasta do cache pode ser qualquer uma em que o usuário grave: o Cine usa uma subpasta `WinRust Cine`, leva para lá o que já existe e só apaga o antigo depois de tudo copiado. "Limpar o cache" apaga os filmes guardados, mas nunca os downloads.
- **Google Drive no Cine** (opcional, nas configurações do Cine): o usuário traz a credencial dele do Google Cloud (tipo "App para computador"), escolhe no navegador a pasta de filmes e a de séries, e cada download pode ir para lá pelo botão "…"; depois de enviado, o arquivo sai do PC. A opção "Enviar downloads automaticamente", desligada por padrão, manda todos. O envio continua de onde parou se a internet cair ou a janela fechar. O Cine só enxerga as pastas escolhidas e o que ele mesmo criou (`drive.file`); a chave fica cifrada pelo Windows para aquele usuário. "Desconectar" só esquece as pastas neste PC. Testado com o Google de verdade em 25/12: um filme e um episódio de teste, com pastas novas criadas dentro das escolhidas. Com o projeto do Google em "Testando", o acesso vence a cada 7 dias. **Falta testar** com um filme inteiro.
- **DLSS 5 no Player:** ainda não existe neste projeto. Só entra quando a NVIDIA publicar uma biblioteca oficial para isso.
- **Legendas e áudio no Player** (botão CC ou tecla C): lista as faixas de áudio e todas as legendas, agrupadas por idioma: as de dentro do vídeo, as da pasta do filme (`.srt`, `.vtt`, `.ass`, `.ssa`) e, pelo Cine, as do torrent e dos complementos de legendas do Stremio, como o OpenSubtitles. A do seu idioma entra sozinha quando o áudio é de outro. Dá para adiantar, atrasar, mudar o tamanho e **sincronizar com o som** (tecla J): o Player compara as falas do áudio com os tempos da legenda, neste computador, e só mexe quando tem certeza.
- **Som Dolby no Player:** AC-3 e E-AC-3, comuns em filmes MKV, tocam mesmo sem o decodificador que o Windows deixou de trazer. DTS ainda fica sem som, mas a imagem abre.
- **Uso do Player:** continua de onde parou, clique pausa e clique duplo abre a tela cheia, roda do mouse muda o volume, repetição, velocidade, quadro a quadro, salvar quadro, sempre no topo e teclas de mídia. F1 mostra os atalhos.
- **Fechar sem erro:** os programas não registram mais uma falha no Windows ao fechar (`common/src/text.rs`).
- **Ícones dos apps extras:** barra, miniaturas, fixados e "Abrir com" mostram o ícone de cada programa, não o do Bloco de Notas.
- **Avisos de todos os programas:** com o Explorer desligado, os avisos dos outros programas aparecem em cartões com botões, campo Responder e barra de progresso. O conteúdo é lido do banco de avisos do Windows, e a resposta volta pelo canal que cada programa registrou. Precisa dos apps extras instalados; sem eles, continua o balão simples.
- **Explorer que volta sozinho:** se ele assumir a tela sem ser chamado, com a barra dele por cima da nossa, o `rs-shell` o encerra e recoloca o ShellAppRuntime.
- **Captura e tecla Windows enviadas por programas:** as teclas que o Logi Options+ e o teclado virtual enviam também abrem a captura e o Iniciar do WinRust.
- **Início com o Windows:** a barra sobe antes de tudo, sem janela de comando e sem a barra do Windows aparecer antes.
- **Cor do Windows:** a cor de destaque do Windows segue o tema do WinRust (dá para desligar).
- **Explorador:** renomear um atalho não perde mais o `.lnk`, e abrir um `.zip` na área de trabalho não troca mais os ícones pelo conteúdo dele.
- **Modo eficiência no dia a dia:** opção na página Aceleração do Gerenciador, desligada por padrão. Um programa em segundo plano que ocupa mais de meio núcleo por um minuto cede a vez ao que está em uso (`common/src/eco.rs`).
