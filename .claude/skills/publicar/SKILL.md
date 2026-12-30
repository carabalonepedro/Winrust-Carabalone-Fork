---
name: publicar
description: Publica uma nova versão fork.N do WinRust no repositório.
disable-model-invocation: true
---

# Publicar uma versão

Digitar `/publicar` aprova commit e push **desta** versão. Se um passo falhar, pare e conte; não pule.

**Todo push na `main` publica.** O `.github/workflows/release.yml` compila, testa, dá o próximo número `fork.N` e cria o release, mesmo que só um texto tenha mudado. Não crie release nem tag à mão: sairia duplicado. Não faça push na `main` sem querer uma versão nova.

`R=carabalonepedro/Winrust-Carabalone-Fork`.

1. **Conferir.** `git status` e `git diff`: só o que é desta versão, sem código de medição, segredo ou caminho pessoal. `git fetch origin main`: a `origin/main` precisa ser ancestral do `HEAD`. O número atual vem de `gh release list -R $R`.
2. **Testar.** `cargo test --release --workspace --no-fail-fast` e `cargo test --release` em `plugins/rust-search` e em `plugins/cine`, como o GitHub fará. Só é aceitável a queda do `rust-explorer` em `combase.dll`; rode de novo esse teste. Formato e Clippy como no `CLAUDE.md`. Depois chame o agente `revisor-winrust` sobre o que mudou desde a última versão, corrija o que ele confirmar e repita os testes do que foi corrigido.
3. **Anotar** em `PENDENTES.md` o que mudou, o que falta ver na tela e os limites.
4. **Commit** em português, com a identidade noreply do GitHub: `git -c user.name=Pedro -c user.email="265009546+carabalonepedro@users.noreply.github.com" commit`. A primeira linha de cada commit vira a nota da versão: escreva para quem usa o programa.
5. **Push:** `git -c credential.helper= -c credential.helper='!gh auth git-credential' push origin HEAD:main`.
6. **Acompanhar.** `gh run list -R $R -w release.yml -c $(git rev-parse HEAD)` dá o ID; depois `gh run watch ID -R $R --exit-status` em segundo plano. Costuma levar de 11 a 22 minutos. Se falhar, veja `gh run view ID -R $R --log-failed`; nada foi publicado.
7. **Conferir o download:** `gh release download` do release novo numa pasta temporária, `tr -d '\r' < SHA256SUMS.txt | sha256sum -c -`, e o commit do release (`targetCommitish`) igual ao enviado.
8. **Limpar:** apague `target/debug`, também em `plugins/rust-search` e `plugins/cine`.

Responda com o link, o que mudou e o que falta testar. Não rode o instalador: quem instala é o usuário. Lembre que a instalação tira o DLSS 5 do PC dele. `scripts/publish.ps1` e `scripts/release.ps1` são do projeto original e não servem aqui.
