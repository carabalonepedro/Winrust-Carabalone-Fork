---
name: publicar
description: Publica uma nova versão fork.N do WinRust no repositório privado.
disable-model-invocation: true
---

# Publicar uma versão

Digitar `/publicar` aprova commit, push e release **desta** versão. Se um passo falhar, pare e conte; não pule.

`R=carabalonepedro/Winrust-Carabalone-Fork`, `E=../WinRust-fork-entrega`.

1. **Conferir.** `gh repo view $R --json visibility` deve dizer `PRIVATE`. `git status` e `git diff`: só o que é desta versão, sem código de medição, segredo ou caminho pessoal. O próximo número vem de `gh release list -R $R`.
2. **Testar.** `cargo test --release --workspace --no-fail-fast` e `cargo test --release` em `plugins/rust-search`. Só é aceitável a queda do `rust-explorer` em `combase.dll`; rode de novo esse teste. Depois chame o agente `revisor-winrust` sobre o que mudou desde a última versão e corrija o que ele confirmar.
3. **Anotar** em `PENDENTES.md` o que mudou e o que falta ver no notebook.
4. **Compilar.** `powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-all.ps1`.
5. **Entregar.** Copie `target/release/plugin-launcher.exe` para `$E/WinRust-fork.exe`, e `PENDENTES.md` e `FORK.md` para `$E`. Em `$E`: `sha256sum -b WinRust-fork.exe winrust-mcp.exe winrust-mcp-linux > SHA256SUMS.txt` e `sha256sum -c SHA256SUMS.txt`. Se `tools/winrust-mcp` mudou, atualize antes os dois executáveis dele.
6. **Commit** em português, com a identidade só neste comando: `git -c user.name=Pedro -c user.email="$(git log -1 --format=%ae)" commit`.
7. **Push:** `git -c credential.helper= -c credential.helper='!gh auth git-credential' push origin main`.
8. **Release:** `gh release create v0.8.3-fork.N $E/WinRust-fork.exe -R $R --title "WinRust Carabalone Fork 0.8.3-fork.N" --notes-file NOTAS --target $(git rev-parse HEAD) --latest`. Notas curtas: o que mudou, o que não foi verificado e o SHA-256.
9. **Conferir o download:** `gh release download` numa pasta temporária e `cmp` com o original.
10. **Limpar:** apague `target/debug` e `plugins/rust-search/target/debug`.

Responda com o link, o que mudou e o que falta testar. Não rode o instalador: quem instala é o usuário. `scripts/publish.ps1` e `scripts/release.ps1` são do projeto original e não servem aqui.
