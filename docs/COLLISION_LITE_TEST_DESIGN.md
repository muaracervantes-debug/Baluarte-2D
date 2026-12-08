# Teste Lite de Colisão — desenho da implementação

Status: implementação em andamento  
Branch: `benchmark/collision-lite`  
Base: `benchmark/local-technique-matrix`

## Objetivo

Criar um benchmark determinístico, isolado da renderização e da navegação por Flow Field, que compare as técnicas locais já presentes no projeto. O benchmark não deve misturar resolução posicional, prevenção por velocidade e movimento coletivo como se fossem o mesmo algoritmo.

## Duas trilhas obrigatórias

### Trilha A — resolução de contatos / colisão posicional

| Caso | Implementação atual | Papel |
|---|---|---|
| Disabled | `collision_enabled = false` e nenhum solver de steering | Controle negativo: custo-base e sobreposição sem correção. |
| Detect Only | Busca e contabilização dos contatos, sem aplicar correção | Controle de custo da detecção. Requer separar/expôr o estágio de detecção. |
| Legacy Position Correction | Kernel `collision_correction_from` com 1 passe | Referência real atual. |
| PBD-style 2 / 4 passes | Mesmo kernel legado com 2 ou 4 iterações | Variantes iterativas; não reportar como implementações independentes de PBD acadêmico. |
| HardBody profile | Perfil atual: 8 passes e até 16 vizinhos | Variante mais cara do kernel legado; não alegar solver rígido completo. |
| PBD + SPH | Resposta SPH na velocidade + correção posicional | Híbrido. Relatar separadamente custo de steering/pressão e resolução. |

**Regra:** o mesmo conjunto de posições, diâmetro, Spatial Hash, limite de candidatos e condição inicial deve ser usado em cada comparação pareada. Se um perfil altera o limite de vizinhos, isso deve aparecer explicitamente nos metadados do resultado.

### Trilha B — prevenção e movimento local

Todos estes métodos alteram a velocidade, não garantem separação física de corpos já sobrepostos. O teste executa sem Flow Field e sem obstáculos de navegação, com destino e velocidades iniciais idênticos.

| Caso | Configuração |
|---|---|
| Steering + Separation Continuous | `solver=Steering`, `separation_mode=Continuous` |
| Steering + Separation OverlapOnly | `solver=Steering`, `separation_mode=OverlapOnly` |
| Soft Separation | `solver=Steering`, `soft_separation=true` |
| ORCA Inspired | `solver=OrcaInspired` |
| ORCA/RVO2 project implementation | `solver=OrcaRvo2`; não afirmar conformidade com a implementação oficial RVO2 |
| SPH | `solver=Sph` |
| Density Pressure | `solver=DensityPressure`; variante da resposta SPH |
| Aggregate Dynamics | `solver=AggregateDynamics` |
| Continuum Congestion | `solver=ContinuumCongestion` |
| Aggregate UIC-inspired | `solver=AggregateUic`; modelo inspirado em UIC, não reprodução integral |

## Cenários

Todos os cenários são gerados deterministicamente a partir de uma seed fixa e recriados antes de cada repetição.

1. `initial_overlap`: todos os agentes iniciam em uma região compacta com sobreposições controladas.
2. `dense_pack`: alta densidade com posições distribuídas, sem coincidência exata de todos os centros.
3. `wall_pressure`: fluxo de entrada controlado contra uma parede sólida.
4. `narrow_gate`: fluxo contra uma barreira com uma abertura de largura fixa.
5. `open_pressure`: fluxo frontal controlado em campo aberto, sem obstáculo.

A implementação deve documentar as dimensões, coordenadas e largura da abertura; não depender de estruturas aleatórias da partida normal.

## Métricas

Por repetição e por caso:
- tempo total do passo e tempo por etapa;
- rebuild do Spatial Hash;
- candidatos examinados, pares únicos e contatos reais;
- contatos resolvidos e correções aplicadas;
- penetração média, máxima e percentagem de agentes ainda sobrepostos;
- número de agentes atravessando parede/barreira;
- throughput do gargalo (agentes que cruzam a linha de saída por segundo);
- agentes parados/presos, com definição objetiva e janela temporal;
- quantidade de agentes vivos e parâmetros efetivos do caso.

Contadores de pares/contatos devem ser exatos no modo de validação. Se houver modo amostrado para reduzir custo, o JSON deve marcá-lo como estimativa e não misturá-lo com contadores exatos.

## Metodologia

- Passo fixo de simulação: 1/20 s.
- Aquecimento em instância descartável.
- Cada repetição recria a população do zero.
- Mesma seed e mesma condição inicial para todos os métodos pareados.
- Ordem de métodos alternada/determinística por repetição para reduzir viés térmico.
- Medir relógio real e tempo de CPU; não confundir tempo simulado com duração real.
- Rodar serial ou paralelo de forma explícita e registrar número de threads.
- Valores padrão devem permitir um smoke test pequeno; 100.000 agentes será um perfil de benchmark pesado.
- JSON único, com versão do schema, commit, branch, parâmetros, resultados por repetição e resumo estatístico.

## Arquitetura proposta

1. `ZombieCrowd` recebe uma API de benchmark dedicada para:
   - dispor agentes deterministicamente, inclusive posições sobrepostas;
   - configurar velocidades iniciais;
   - executar etapa local sem Flow Field, obstáculos, LOD, Sleep/Wake, Stuck Detection ou renderização;
   - separar busca/detecção, resposta de velocidade e resolução posicional;
   - consultar métricas exatas de validação.
2. Binário `src/bin/collision_lite.rs` apenas interpreta CLI, cria cenários, executa repetições e grava JSON.
3. Scripts Windows `scripts/run_collision_lite.bat` e `.ps1`.
4. Testes unitários pequenos verificam geometrias conhecidas, contatos, resolução e atravessamento antes de permitir população grande.

## Fora do escopo

- Sleep/Wake, Collision Freeze, Stuck Detection, Staggered Updates/Wake e Event-driven Movement.
- Flow Field, navegação hierárquica, setores/portais e Cell Capacity.
- Renderização, FPS da janela e GPU.
- Declarar um método vencedor antes de validar a qualidade e a equivalência das condições iniciais.

## Critério de pronto

O teste só será liberado para execução do usuário quando:
1. o binário compilar em Windows;
2. smoke tests de 100/1.000 agentes passarem;
3. geometrias pequenas tiverem contagens esperadas;
4. o JSON for parseável e incluir todos os parâmetros;
5. o CI estiver verde;
6. os métodos com implementação compartilhada estiverem explicitamente rotulados como variantes.
