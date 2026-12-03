# Baluarte 2D

MVP independente do projeto principal Baluarte 3D. Todo o código do projeto é escrito em Rust.

## Marco atual: armazenamento de chunks do terreno

Esta primeira etapa implementa somente a estrutura de armazenamento do terreno. Não existe geração procedural, câmera, renderização ou entidades ainda.

### Decisões

- Chunks de tamanho fixo: **32 × 32 células**.
- Armazenamento esparso: somente chunks solicitados são alocados.
- Chunks armazenados em `HashMap<ChunkCoord, Chunk>`.
- Células contíguas em memória, em ordem de linha (`x + y * 32`).
- Coordenadas negativas tratadas com `div_euclid` e `rem_euclid`.
- Espaço ainda não alocado é lido como `Tile::Empty`, sem criar chunks.
- Alterações incrementam a revisão do chunk e marcam sua geometria futura como suja.
- Alterações nas bordas também marcam os chunks vizinhos carregados como sujos.

### Estrutura

```text
src/
  lib.rs   # coordenadas, tipos de célula, Chunk e Terrain
  main.rs  # executável mínimo para verificar a inicialização
```

### Executar

Requer Rust stable.

```bash
cargo run
cargo test
cargo fmt --check
```

### Próximas etapas possíveis

1. Renderização 2D dos chunks.
2. Câmera e seleção dos chunks visíveis.
3. Alteração de células por entrada do jogador.
4. Streaming e persistência em disco.

Essas etapas ainda não fazem parte da implementação atual.
