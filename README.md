# Baluarte 2D

MVP independente do projeto principal Baluarte 3D. Todo o código do projeto é escrito em Rust.

## Marco atual: chunks, câmera, movimentação e ciclo de dia/noite

O projeto já possui o armazenamento esparso de chunks 32 × 32 e agora abre uma janela 2D com um marcador temporário de jogador.

### Executar

Requer Rust stable e uma GPU/driver compatível com wgpu.

### Baixar o executável para Windows

A cada atualização enviada para esta branch ou para o Pull Request, o GitHub Actions compila a versão Windows x64 em modo `release` e publica o arquivo `baluarte-2d.exe` como artefato baixável por 30 dias.

Para baixar:
1. Abra a aba **Actions** do repositório.
2. Entre na execução mais recente de **Rust checks**.
3. Na seção **Artifacts**, baixe **Baluarte-2D-Windows-x64**.
4. Extraia o ZIP e execute `baluarte-2d.exe`.

O executável é gerado automaticamente pelo CI para Windows x64; não é necessário instalar Rust para executá-lo. Uma GPU e drivers compatíveis continuam sendo necessários.

### Arquivo de log para diagnosticar problemas

Ao iniciar, o jogo cria ou atualiza `baluarte.log` **na mesma pasta do `baluarte-2d.exe`**.

O arquivo registra:
- Inicialização do jogo, janela, adaptador gráfico e dispositivo GPU.
- Falhas ao criar a janela, inicializar o wgpu ou iniciar o loop principal.
- Erros de validação e erros não tratados do wgpu.
- Panics, incluindo backtrace quando disponível.

O log é gravado e descarregado em disco a cada mensagem. Cada nova execução acrescenta informações ao arquivo, preservando o histórico. Caso o jogo feche sozinho, envie `baluarte.log` junto com a descrição do que aconteceu.

```bash
cargo run
cargo test
cargo fmt --all -- --check
```

### Controles

- **WASD:** movimentar o jogador.
- **Scroll do mouse:** aproximar e afastar a câmera.
- **Esc:** fechar a janela.

### Ciclo de dia e noite

- Um ciclo completo de 24 horas dentro do jogo dura **8 minutos reais**.
- O jogo começa às **08:00**.
- **05:00–08:00:** amanhecer, com aumento gradual da iluminação.
- **08:00–16:00:** dia.
- **16:00–19:00:** anoitecer, com redução gradual da iluminação.
- **19:00–05:00:** noite.
- O relógio é próprio do jogo e não depende do horário do computador.
- O horário e o período atual aparecem no título da janela.

A iluminação ambiente altera a cor do fundo e da grade de referência, incluindo uma tonalidade quente durante o amanhecer e o anoitecer. O marcador do jogador permanece destacado para facilitar a visualização. O sistema já entrega um fator de luz entre 0 e 1 que poderá ser reutilizado posteriormente pelo terreno, construções e entidades.

A câmera acompanha a posição do jogador. A movimentação usa delta time e normaliza a direção diagonal para que andar na diagonal não seja mais rápido.

### Visualização atual

- O quadrado vermelho representa o jogador.
- A grade fina representa o espaçamento de células (32 unidades de mundo por célula).
- As linhas mais fortes delimitam chunks (32 × 32 células).
- A grade é apenas uma referência visual para validar escala, câmera e deslocamento. Ela não cria nem preenche células do terreno.

Ainda não há geração procedural, blocos de terreno renderizados, colisão, animação ou interação com o mundo.

### Estrutura

```text
src/
  lib.rs              # coordenadas, tipos de célula, Chunk e Terrain
  game.rs             # jogador, entrada WASD e câmera
  day_night.rs        # relógio do jogo e progressão da iluminação
  logging.rs          # log persistente e captura de panics
  renderer.rs         # renderização 2D com wgpu e grade de depuração
  main.rs             # janela, loop de jogo e eventos
  shaders/
    world.wgsl        # shader simples para vértices com cor
```

### Tecnologias

- Rust stable
- winit 0.30.13 — janela e eventos de entrada
- wgpu 30.0.2 — renderização
- glam 0.34.3 — vetores e transformação da câmera
- bytemuck — envio seguro dos vértices ao GPU
- pollster — inicialização síncrona do adaptador gráfico

O renderizador reutiliza um buffer de vértices dinâmico e só o aumenta quando a quantidade de vértices necessária excede a capacidade atual.

## Sistema de chunks

- Chunks fixos de **32 × 32 células**.
- Armazenamento esparso em `HashMap<ChunkCoord, Chunk>`.
- Alocação sob demanda.
- Células contíguas em memória, em ordem de linha (`x + y * 32`).
- Coordenadas negativas tratadas com `div_euclid` e `rem_euclid`.
- Consultar espaço não alocado não cria chunks.
- Alterações incrementam a revisão do chunk e marcam sua geometria futura como suja.
- Alterações nas bordas também marcam os chunks vizinhos carregados como sujos.
