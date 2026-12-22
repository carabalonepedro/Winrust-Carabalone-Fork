# WinRust

Programas que substituem partes do Windows. Este glossário fixa os nomes usados no código, nas issues e nos planos.

## Explorer (`plugins/rust-explorer`)

**Operação de arquivo**:
Toda mudança nos arquivos do usuário: colar, soltar, excluir, renomear, criar, desfazer e refazer. Passa sempre por `ops.rs`, que a registra para o Ctrl+Z.
_Evitar_: fileop, transferência (é só uma delas)

**Soltar**:
O fim de um arraste sobre uma pasta, aba, item do trilho ou ícone. A regra é uma só: no mesmo disco move, em outro disco copia, Ctrl copia.
_Evitar_: drop

**Restaurar**:
Tirar um item da Lixeira de volta para uma pasta, com o nome que ele tinha.

**Janela de pastas**:
A janela do gerenciador de arquivos, com abas, endereço, trilho, prévia e um ou dois painéis. Fica em `window.rs`.

**Área de trabalho**:
Os ícones sobre o papel de parede, na tela inteira e atrás de tudo. É outra janela, em `desk.rs`; não tem abas nem painéis e não vai para outra pasta. O que as duas têm em comum fica em `list.rs`.
_Evitar_: desktop, para a janela de pastas aberta na pasta Área de Trabalho

**Painel**:
Uma lista de arquivos com suas abas, histórico e seleção. A janela tem um ou dois, e os dois fazem as mesmas coisas. A barra de ferramentas, as abas e o endereço falam do **painel em foco**, o último em que o teclado ou o mouse entrou.
_Evitar_: painel para a prévia (é "prévia") ou para a barra lateral (é "trilho")

**Lugar**:
O que um painel pode mostrar: o Início, Este Computador, uma pasta, um ZIP aberto, um telefone ou a Lixeira. O caminho é só o endereço; quem diz o que ele é, e se aceita arquivos, é `place.rs`.
_Evitar_: comparar o endereço com um texto fixo

**Linha**:
Um item da lista: arquivo, pasta, unidade, título de data ou a Lixeira da área de trabalho. O nome guardado pode ser um caminho inteiro; o nome mostrado e o que se pode fazer com a linha são perguntados a `row.rs`.
_Evitar_: item (é o do menu e o do trilho)

**Leitura**:
Buscar as linhas de um lugar, fora da thread da janela (`listing.rs`). Até ela chegar, a lista anterior continua na tela sem aceitar ações. Só a última pedida vale.
_Evitar_: carregamento

**Comando**:
O que se pode pedir a um painel: copiar, criar uma pasta, voltar, atualizar. Botão, tecla e menu só dizem qual é; quando ele vale, o que faz e como se chama na tela ficam em `commands.rs`.
_Evitar_: ação (é o que o Ctrl+Z desfaz), atalho (é só a tecla)
