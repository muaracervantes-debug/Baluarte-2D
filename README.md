# Baluarte 2D

MVP independente do projeto principal Baluarte 3D. Todo o código do projeto é escrito em Rust.

## Marco atual: chunks, jogador, ciclo de dia/noite e hordas de zumbis

O projeto possui armazenamento esparso de chunks 32 × 32, câmera, movimentação do jogador e uma simulação inicial de zumbis orientada por flow field. Os zumbis são apenas entidades de teste: não existe spawn natural ou automático.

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

### Testes de navegação e benchmark em JSON

O benchmark mede a simulação de zumbis sem abrir a janela do jogo. Ele executa primeiro a suíte de testes do Rust e, se todos passarem, mede a atualização da multidão e salva um relatório JSON.

**No Windows:** dê dois cliques em `scripts/run_navigation_benchmark.bat`. Para uma verificação rápida, execute no terminal:

```powershell
.\scripts\run_navigation_benchmark.bat --quick
```

A execução completa usa, por padrão, 10.000, 50.000 e 100.000 zumbis em quatro cenários:
- **open_crowd:** grade determinística com espaçamento de 20 unidades, destino distante e mapa aberto.
- **obstacle_corridor:** exatamente a mesma posição inicial, espaçamento e destino de open_crowd; a diferença controlada são quatro paredes com aberturas alternadas.
- **dense_swarm:** spawn radial concentrado e destino próximo; isola densidade dos buckets, steering/separação e colisões.
- **many_portals:** mesma grade distribuída, destino distante e nove paredes sucessivas; pressiona o limite de oito Flow Fields locais de portais e permite observar misses/evicções.

Os cenários open_crowd e obstacle_corridor formam um par comparável: população, posição, espaçamento e destino são iguais. Assim, a diferença entre eles deixa de misturar navegação com uma distribuição espacial mais concentrada.

Cada caso registra primeiro uma atualização com caches frios, antes do aquecimento. Em seguida, executa 10 atualizações de aquecimento e mede 60 atualizações em regime estável. O tempo de aquecimento não entra nas estatísticas de regime estável. A simulação mantém o passo de 20 Hz. O limite de referência é **50 ms por atualização**.

O relatório é salvo em:

```text
benchmark-results/navigation-benchmark.json
```

Esse diretório é ignorado pelo Git para que os resultados da máquina não sejam enviados ao repositório. Envie esse JSON quando quiser que os resultados sejam analisados.

O JSON registra:
- Configuração, commit, sistema operacional, arquitetura, quantidade de threads lógicas e threads do Rayon.
- Tempo de atualização: mínimo, média, mediana, p95, p99, máximo e percentual acima de 50 ms.
- Tempos separados de Flow Field principal, navegação hierárquica, Flow Fields de portais, Spatial Hash, steering/separação, integração e resolução de colisões.
- Quantidade média de setores, portais e buckets; densidade média de zumbis por bucket; hits/misses; pressão sobre a capacidade do cache de portais; zumbis sem rota.
- Diagnóstico completo da primeira atualização com caches frios, separado das estatísticas das atualizações aquecidas.
- SHA do commit identificado pelo launcher ou por git rev-parse HEAD.
- CPU do processo e do sistema, memória do processo e memória usada pelo sistema, amostradas durante o teste.
- Estado da suíte de testes funcionais executada pelo script.

**Opções úteis:**

```powershell
# Comparar multidão distribuída em mapa aberto versus paredes
.\scripts\run_navigation_benchmark.bat --scenario open
.\scripts\run_navigation_benchmark.bat --scenario obstacles

# Isolar densidade alta, steering e colisões
.\scripts\run_navigation_benchmark.bat --scenario dense

# Pressionar o cache de Flow Fields de portais
.\scripts\run_navigation_benchmark.bat --scenario portals

# Definir populações, duração e número de threads do Rayon
.\scripts\run_navigation_benchmark.bat --zombies 10000,50000,100000 --frames 120 --warmup 20 --threads 8

# Salvar em outro arquivo
.\scripts\run_navigation_benchmark.bat --output benchmark-results/teste-2.json
```

O benchmark mede somente a simulação na CPU; não mede FPS de renderização nem utilização da GPU. Compare relatórios usando o mesmo computador, perfil de energia, versão release e programas em segundo plano semelhantes.

### Benchmark independente de comportamento da multidão (100 mil zumbis)

Este é um benchmark adicional, separado dos benchmarks F6-F9, da bateria F8/F9 e do benchmark de navegação. Ele não substitui, altera ou compartilha os relatórios desses testes. Também não abre a janela do jogo: mede diretamente a simulação de zumbis na CPU.

**Como executar no Windows:**

\`\`\`powershell
.\scripts\run_crowd_behavior_benchmark.bat
\`\`\`

Ou pelo PowerShell:

\`\`\`powershell
.\scripts\run_crowd_behavior_benchmark.ps1
\`\`\`

Por padrão, o programa cria uma multidão nova de **100.000 zumbis para cada configuração**, usando sempre a mesma grade inicial determinística, com espaçamento de 20 unidades. Cada teste tem 3 segundos simulados de aquecimento e 20 segundos simulados de medição, a 20 atualizações por segundo. Os parâmetros podem ser alterados pela linha de comando:

\`\`\`powershell
# Execução rápida: continua usando 100 mil zumbis, mas mede por menos tempo
.\scripts\run_crowd_behavior_benchmark.bat --quick

# Rodar também o cenário de controle, em que a multidão se desloca na mesma direção
.\scripts\run_crowd_behavior_benchmark.bat --scenario both

# Ajustar duração e salvar em outro arquivo
.\scripts\run_crowd_behavior_benchmark.bat --warmup-seconds 5 --measure-seconds 40 --output benchmark-results/crowd-40s.json
\`\`\`

**Configurações comparadas:**

1. Sistema atual (referência).
2. Separação direcional desativada, mantendo a correção de colisão.
3. Separação direcional aplicada somente dentro do diâmetro de colisão.
4. Peso de separação reduzido de 2,0 para 0,5.
5. Raio de separação reduzido de 22 para 14 unidades.
6. Limite de 4 vizinhos considerados pelo steering, em vez de 12.
7. Resolução posicional de colisões desativada, mantendo a separação.
8. Limite de 4 vizinhos na resolução posicional, em vez de 8.
9. Correção posicional máxima reduzida de 8 para 3 unidades.
10. Separação e resolução de colisões desativadas.
11. PBD com 1, 2 e 4 iterações Jacobi.
12. SPH com pressão e com pressão + viscosidade.
13. Híbrido PBD + SPH.
14. ORCA-inspired: desvio preditivo recíproco por aproximação temporal (não é a implementação oficial RVO2).
15. Pressão local baseada em densidade, inspirada em Continuum Crowds.
16. Aggregate UIC experimental: grade esparsa 32x32 alinhada ao Spatial Hash, densidade e velocidade média por célula, pressão unilateral não negativa com relaxamento Jacobi e gradiente de pressão aplicado ao movimento individual.
17. Quatro controles UIC: híbrido com separação/colisão atuais, sem separação, sem colisão e quatro iterações de pressão.

O Aggregate UIC é uma aproximação experimental inspirada na restrição de incompressibilidade unilateral de Aggregate Dynamics; não é uma reprodução integral do solver acadêmico. A pressão é calculada uma vez por atualização sobre as células ocupadas, compartilhada em leitura entre os workers e não altera o solver padrão do jogo. O benchmark híbrido mantém separação e correção posicional ativadas.

As variantes PBD usam o mesmo Spatial Hash e corrigem posições em iterações Jacobi, reconstruindo o índice entre iterações. SPH usa um kernel local de suporte compacto para estimar densidade, pressão e suavização de velocidade; nesta comparação, a variante SPH pura não usa a etapa de colisão posicional. A variante ORCA-inspired calcula a aproximação mais próxima prevista entre pares e divide a correção de desvio, mas não implementa o solver de programação linear do RVO2/ORCA completo. Ela é um protótipo de comparação, não deve ser tratada como ORCA canônico. A variante de pressão por densidade isola o efeito de compressão local. Nenhuma dessas configurações altera os padrões do jogo: elas só são ativadas no benchmark independente.

O cenário padrão coloca o alvo no centro da grade para provocar convergência e revelar compactação. \`--scenario one-way\` executa um cenário de controle, com a mesma disposição inicial e um destino distante. \`--scenario both\` executa os dois cenários.

**O relatório JSON registra:**

- Tempo de atualização total e tempos separados de Spatial Hash, steering/separação, integração e resolução de colisões.
- Média, mediana, p95, p99, máximo e percentual de atualizações acima de 50 ms.
- Evolução por segundo da densidade dos buckets, máximo e p95 de ocupação, velocidade média e percentual de zumbis praticamente parados.
- Estimativas amostradas de vizinhos próximos, zumbis com sobreposição e profundidade média/máxima da sobreposição.
- CPU do processo e do sistema, RAM do processo e memória usada pelo sistema.
- Configuração exata, população, cenário, duração, hardware, quantidade de workers do Rayon e commit testado.

As consultas reais de separação e colisão examinam no máximo oito entradas por bucket vizinho (até 72 candidatos por zumbi em uma consulta de 3 × 3 buckets). Quando um bucket está mais cheio, os candidatos são amostrados de forma espacialmente distribuída e com rotação determinística por zumbi/célula, evitando favorecer sempre os primeiros índices. O limite reduz o custo máximo da consulta sem desativar separação ou colisão. Os indicadores de vizinhos e sobreposição continuam sendo estimativas de uma amostra determinística limitada a 4.096 zumbis e usam a mesma regra de amostragem. O JSON também registra candidatos examinados por etapa e por zumbi amostrado, distância média ao destino, progresso médio por atualização e percentual de zumbis que avançaram em direção ao destino. Ocupação dos buckets, velocidade e progresso são calculados sobre a população inteira.

O benchmark mede a simulação na CPU; não inclui janela, renderização ou GPU. A duração informada é tempo simulado: a duração real depende do desempenho do computador. O JSON é criado no início e atualizado depois de cada configuração concluída, preservando resultados parciais caso a execução seja interrompida.

O arquivo padrão é:

\`\`\`text
benchmark-results/crowd-behavior-benchmark.json
\`\`\`

Os resultados ficam isolados dos arquivos \`navigation-benchmark.json\`, \`rendering-benchmark-*.json\` e \`rendering-benchmark-suite-*.json\`.

### Benchmark de desempenho em tempo real (CPU + GPU)

Além do benchmark isolado da simulação, o jogo possui um benchmark integrado para medir a execução real com a janela, terreno, zumbis, UI, envio de dados e GPU.

**Como executar:**

1. Abra o jogo e defina a quantidade desejada de zumbis no menu de pausa.
2. Retome o jogo e posicione a câmera/resolução no cenário que deseja testar.
3. Pressione **F6** para iniciar a captura.
4. Os primeiros **3 segundos** são usados como aquecimento e não entram nas estatísticas.
5. O jogo coleta **30 segundos** de dados automaticamente. Pressione **F6** novamente para encerrar e salvar antes disso.
6. O relatório também é salvo automaticamente se a captura terminar ou se o jogo for fechado depois do aquecimento.

**Há dois modos de benchmark integrado:**
- **F6 — Completo:** 3 segundos de aquecimento + 30 segundos de medição. Recomendado para comparações e estatísticas mais estáveis.
- **F7 — Rápido:** 1 segundo de aquecimento + 10 segundos de medição. Coleta as mesmas categorias, métricas por frame, consultas de GPU, telemetria de CPU/RAM, composição visual e contexto de hardware/cena. A diferença é somente o tempo total de coleta; haverá menos amostras e, portanto, menor confiança estatística.

Os dois modos usam a mesma instrumentação e salvam arquivos separados (`rendering-benchmark-full-*.json` e `rendering-benchmark-fast-*.json`). Pressione a mesma tecla novamente para encerrar a captura manualmente.

**Baterias automatizadas de terreno e população:**
- **F8 — Rápida:** percorre o mapa e testa **0, 1.000, 10.000 e 100.000 zumbis**. Cada população recebe **5 segundos de aquecimento + 15 segundos de medição**.
- **F9 — Completa:** percorre o mapa e testa **0, 1.000, 10.000, 50.000 e 100.000 zumbis**. Cada população recebe **10 segundos de aquecimento + 60 segundos de medição**.

Ao iniciar, o jogador percorre automaticamente uma rota quadrada de 1.024 unidades por lado, enquanto o jogo materializa os chunks em uma vizinhança de 3 × 3 ao redor dele. Depois retorna exatamente à posição inicial, a câmera o acompanha e o mapa estabiliza por 2 segundos. Os chunks carregados permanecem na memória durante todos os cenários.

Cada cenário começa com a população exata solicitada, criada novamente a partir da posição inicial do jogador. Durante aquecimento e medição, o jogador e a câmera permanecem parados; os zumbis continuam simulando e perseguindo o jogador. O relógio de dia/noite e o spawn natural ficam suspensos durante toda a bateria. Entradas do teclado, mouse, construção, mineração e mudanças manuais de população são bloqueadas. Mineradoras, ataques de zumbis às construções e torretas também ficam temporariamente parados para que a população não seja reduzida e o cenário permaneça igual entre os testes. As estruturas continuam visíveis e participam da navegação/atração dos zumbis.

A bateria gera **um único JSON consolidado**: `rendering-benchmark-suite-*.json`. Esse arquivo é criado assim que o teste começa e atualizado depois de cada cenário. Dentro de `scenarios`, cada item identifica o índice do teste, a população de zumbis e contém o relatório completo em `benchmark_report`: contexto do computador/cena, resumo estatístico, amostras de CPU/RAM, tempos de GPU e dados de cada frame. Assim, não é necessário juntar arquivos manualmente: envie somente esse JSON para análise. O campo `completed` indica se toda a bateria terminou; `scenario_count_completed` informa quantos cenários foram concluídos. Se a preparação de uma população falhar por falta de memória, o JSON parcial registra o erro e preserva os cenários já concluídos. Fechar o jogo também deixa o manifesto parcial disponível.

Tempo apenas de aquecimento e medição: **F8 = 80 segundos** para quatro populações; **F9 = 5 minutos e 50 segundos** para cinco populações. A exploração do mapa acontece antes desses tempos.

**Estabilidade da cena durante a captura:** o relógio de dia/noite e o diretor de hordas naturais ficam suspensos desde o início até o último frame do benchmark. Assim, uma captura iniciada durante o dia não atravessa para a noite, e uma captura iniciada à noite não recebe novas hordas naturais. Os zumbis que já existiam continuam sendo simulados normalmente. Para evitar alterações acidentais na população, os atalhos **Z** (adicionar), **X** (limpar) e a ação de definir população pelo menu de pausa ficam bloqueados durante a captura. O JSON registra horário/período inicial e informa que o spawn natural foi suspenso; a população por frame continua registrada.

A captura não congela toda a simulação: movimento do jogador, zumbis existentes, estruturas e renderização continuam funcionando. Para comparar duas execuções, mantenha a mesma população, posição/câmera, construções e estado de pausa. Não movimente o jogador/câmera nem altere a cena durante a medição.

O arquivo será criado na pasta do executável:

```text
benchmark-results/rendering-benchmark-<data>.json
```

Envie esse JSON para análise. Ele contém os dados brutos por frame, os resumos estatísticos e o contexto da máquina/cena. A captura não altera a quantidade de zumbis, resolução, zoom ou regras da simulação. Durante a gravação, o título da janela mostra a contagem regressiva.

**O relatório inclui:**

- **Conteúdo visual da tela:** contagens por frame do que foi efetivamente incluído na geometria renderizada: tiles por tipo, estruturas visíveis por categoria, projéteis visíveis, jogador, menu de pausa, menu de construção e HUDs. O JSON guarda dados brutos por frame e médias/picos. Não é uma captura de pixels/screenshot; são métricas da composição enviada à GPU.
- **Frame pacing:** intervalo real entre frames, FPS médio, aproximação de 1% low, mediana, p95, p99 e quantidade de frames acima de 16,67 / 33,33 / 50 / 100 ms.
- **CPU do jogo:** tempo total de processamento de cada frame; movimentação do jogador/câmera; relógio e spawn; mineração; atualização de alvos; simulação de zumbis; navegação, Flow Field, Spatial Hash, steering, integração e colisões; atualização de mineradoras, ataques e torretas.
- **Renderização na CPU:** tempo para adquirir a superfície, montar terreno, estruturas, instâncias de zumbis, projéteis, jogador e UI; upload de buffers; codificação/submissão de comandos; chamada de apresentação.
- **GPU:** tempo do render pass por timestamp queries assíncronas, somente quando suportado pelo adaptador. A medição não inclui espera pela superfície, scan-out ou latência do monitor.
- **Composição visual por frame:** quantidade de tiles visíveis por tipo (grama, pedra, ferro, carvão e água), muros, torretas, alarmes e mineradoras dentro da câmera, projéteis efetivamente desenhados, marcador do jogador e presença dos menus/HUDs. Isso diferencia população total de entidades que realmente entram na imagem.
- **Contagem de trabalho gráfico:** população total, zumbis candidatos e efetivamente desenhados, buckets espaciais, chunks carregados, blocos de terreno visíveis, estruturas, projéteis, vértices, bytes enviados aos buffers e draw calls.
- **Uso de recursos:** CPU total do computador, CPU do processo, uso de cada processador lógico, utilização 3D da GPU quando o Windows/driver disponibilizar o contador, RAM do sistema, memória residente do processo e memória virtual do processo.
- **Contexto de execução:** modelo/driver/backend da GPU, formato e modo de apresentação, capacidade máxima de buffer, suporte a timestamp queries, processador, sistema operacional, quantidade de RAM, resolução, escala DPI, estado maximizado, monitor/taxa de atualização, população e posição da câmera.

**Como interpretar medidas importantes:**

- `frame_delta_ms` é o intervalo entre eventos de redraw e inclui a espera do loop de eventos/apresentação. É a melhor referência para saber o ritmo percebido pelo jogador.
- `frame_cpu_ms` é o tempo de CPU gasto processando o frame depois que o evento de redraw começa. Não inclui o tempo ocioso antes do próximo evento.
- `surface_acquire_ms` pode revelar espera por uma imagem disponível na cadeia de apresentação.
- `present_call_ms` mede somente o tempo da chamada de apresentação no lado da CPU; não representa quando o monitor terminou de exibir o frame.
- `gpu_render_pass_ms` é medido pela GPU e chega de forma assíncrona. Se o adaptador não suportar timestamp queries, o relatório informa que o recurso está indisponível.
- CPU do processo pode passar de 100% quando usa mais de um núcleo. A CPU total e a CPU por núcleo ajudam a identificar saturação de um único núcleo que ficaria escondida na média geral.

Para comparar modo janela e maximizado, faça duas capturas sem mudar a quantidade de zumbis, zoom, posição da câmera ou cenário. Evite movimentar a câmera, abrir menus, pausar, alternar para outro aplicativo ou executar outras tarefas durante os 30 segundos. O campo `paused` marca frames capturados enquanto o menu de pausa está aberto.

A instrumentação detalhada e as consultas de timestamp da GPU ficam desativadas fora da captura para reduzir o impacto sobre o FPS normal. O monitor de CPU/RAM/GPU continua coletando dados em uma thread separada, aproximadamente duas vezes por segundo.

### Controles

- **WASD:** movimentar o jogador.
- **Scroll do mouse:** aproximar e afastar a câmera.
- **Z:** adicionar rapidamente uma onda de 1.000 zumbis.
- **X:** remover todos os zumbis de teste.
- **Esc:** abrir/fechar o menu de pausa.
- **Menu de pausa:** clicar no campo, digitar a quantidade e pressionar **Enter** ou clicar em **ADICIONAR ZUMBIS**. Também é possível clicar em **VOLTAR AO JOGO** para retomar.
- **F6:** iniciar/parar o benchmark integrado completo (30 s).
- **F7:** iniciar/parar o benchmark integrado rápido (1 s de aquecimento + 10 s de medição).
- **F8:** iniciar a bateria automatizada rápida (quatro populações).
- **F9:** iniciar a bateria automatizada completa (cinco populações).\n- **Alt + F4:** fechar a janela.

O menu pausa o jogador, o relógio de dia/noite e a simulação dos zumbis. A quantidade não possui um limite fixo de população: o spawn depende da memória disponível e da capacidade de alocação do sistema. O campo aceita os números da fileira superior ou do teclado numérico, **Backspace** para corrigir e **Delete** para limpar. Valores que não cabem no tipo numérico ou para os quais não seja possível reservar memória são rejeitados, sem spawn parcial. O campo também bloqueia entradas longas demais em vez de truncá-las silenciosamente.

### Indicadores de desempenho

Um painel fixo no canto superior esquerdo mostra somente:
- **FPS:** média de quadros por segundo em uma janela de aproximadamente meio segundo.
- **RAM:** memória física usada pelo sistema, em GB, acompanhada do percentual.
- **CPU:** utilização global do processador.
- **GPU:** utilização agregada dos motores 3D do Windows, obtida pelos contadores de desempenho do Windows. Em plataformas sem esse contador, ou quando o driver não expõe os motores 3D ao Windows, aparece **N/D**.

CPU, RAM e GPU são atualizadas em uma thread de monitoramento separada, aproximadamente duas vezes por segundo, para evitar consultas de hardware no loop de renderização. Os valores de CPU, RAM e GPU representam o uso total do computador, não apenas o processo do jogo.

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

### Zumbis e navegação por flow field

- O jogo inicia com **zero zumbis**. Não existe spawn natural ou automático. Eles aparecem somente por ação manual no menu de pausa ou pelo atalho **Z**.
- O atalho **Z** adiciona uma onda de 1.000 zumbis; o menu de pausa permite informar qualquer quantidade positiva que caiba na memória disponível. Não existe limite artificial fixo. **X** limpa a população.
- Os zumbis são organizados em hordas contíguas de até **50 entidades**, mantendo a arquitetura preparada para grupos com destinos próprios.
- As hordas que perseguem o mesmo destino compartilham um único flow field. O campo é calculado do destino para o restante da área usando Dijkstra reverso com custos cardinais/diagonais; cada zumbi consulta a direção local em O(1), sem executar A* individualmente.
- O campo possui células de navegação de 128 unidades e uma região de 97 × 97 células. Só é reconstruído quando o jogador muda de célula de navegação ou quando a revisão da malha de navegação muda.
- A malha de navegação já possui armazenamento esparso de células bloqueadas e revisão de alterações. Como o protótipo ainda não tem obstáculos físicos, ela começa vazia; a busca já respeita paredes futuras e impede cortar diagonalmente os cantos de dois bloqueios.
- Uma grade espacial divide os zumbis em buckets de 32 unidades. A separação local consulta apenas buckets vizinhos e limita a quantidade de vizinhos verificados, evitando comparar cada zumbi com todos os outros.
- A IA executa em passo fixo de **20 atualizações por segundo**, enquanto a renderização interpola as posições entre passos.
- Posições, velocidades e posições anteriores ficam em vetores contíguos; descritores de horda armazenam intervalos desses vetores. Buffers de simulação, interpolação, vértices e buckets são reutilizados.
- Todos os zumbis continuam sendo simulados mesmo fora da tela. Apenas a renderização elimina entidades fora do campo de visão.
- A multidão é enviada ao GPU em um único lote de vértices/draw call, sem um draw call por zumbi.

A velocidade dos zumbis é atualmente fixa e eles apenas perseguem o jogador; ainda não atacam, colidem com o terreno, detectam estruturas ou surgem naturalmente. O sistema de grupos e destinos compartilhados prepara o caminho para adicionar divisão/fusão de hordas e campos por destino quando o protótipo tiver múltiplos objetivos e obstáculos reais.

A câmera acompanha a posição do jogador. A movimentação usa delta time e normaliza a direção diagonal para que andar na diagonal não seja mais rápido.

### Visualização atual

- O quadrado vermelho representa o jogador; os zumbis são representados em verde escuro.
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
  pause_menu.rs       # menu de pausa, entrada numérica e ações de spawn
  metrics.rs          # amostragem de FPS, CPU, RAM e GPU
  logging.rs          # log persistente e captura de panics
  renderer.rs         # renderização 2D em lote, grade e marcadores das entidades
  zombies.rs          # hordas, navegação, flow field e separação espacial
  bin/
    navigation_benchmark.rs # benchmark reproduzível e relatório JSON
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
- sysinfo — métricas de CPU e RAM do sistema
- Windows PDH — métrica de utilização dos motores 3D da GPU no Windows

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

Scripts de teste e benchmark:

```text
scripts/run_navigation_benchmark.bat     # Windows: cargo test + benchmark
scripts/run_navigation_benchmark.ps1      # PowerShell: cargo test + benchmark
```


### Experimentos adicionais de comportamento de multidão

O benchmark independente também compara:

- **Aggregate Dynamics (inspirado em UIC):** combina atração pelo alvo, alinhamento com a velocidade média local e resposta à pressão de densidade. Não substitui a navegação por flow field.
- **Continuum-inspired congestion:** calcula um gradiente local de densidade e usa esse gradiente para desviar de regiões comprimidas. É uma aproximação local; não implementa o modelo completo de Continuum Crowds com campo global de custo/velocidade.
- **ORCA-inspired:** permanece uma aproximação preditiva e não deve ser confundida com a implementação canônica RVO2/ORCA.

Essas variantes são exclusivas do executável de benchmark. O solver padrão do jogo continua sendo o sistema atual. Os resultados devem ser avaliados em conjunto com progresso até o alvo, sobreposição, velocidade, congestionamento e custo de CPU; reduzir sobreposição isoladamente não é necessariamente desejável para zumbis, que precisam conseguir comprimir e pressionar barreiras.


O benchmark inclui também uma variante **ORCA/RVO2** separada da aproximação `ORCA-inspired`. Ela constrói restrições recíprocas de velocidade para os vizinhos próximos e usa programação linear 2D para selecionar a velocidade permitida mais próxima da desejada. Para manter custo limitado, considera até 16 vizinhos próximos, com candidatos obtidos pela grade espacial. Essa limitação deve ser considerada ao comparar com a implementação de referência completa do RVO2.


- **HardBody — corpos sólidos:** desativa o steering de separação e resolve apenas contatos posicionais iterativos. Em buckets com até 256 entidades, examina todos os candidatos; em buckets maiores, usa uma amostra limitada para evitar custo quadrático explosivo. Considera até 16 contatos por zumbi e executa oito iterações de correção por passo. É uma aproximação experimental de corpos rígidos por projeção posicional, não um solver físico completo: não modela massa, impulso, atrito ou rotação e pode manter penetração residual em congestionamento extremo.
- **Spawn overlap recovery:** cenário adicional com até 256 zumbis inicialmente na mesma coordenada. Executa somente baseline e HardBody para medir a recuperação de uma sobreposição inicial profunda. É um teste de estresse controlado, separado dos cenários de 100 mil zumbis.
