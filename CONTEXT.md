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

**Painel**:
Uma lista de arquivos com suas abas, histórico e seleção. A janela tem um ou dois.
_Evitar_: painel para a prévia (é "prévia") ou para a barra lateral (é "trilho")
