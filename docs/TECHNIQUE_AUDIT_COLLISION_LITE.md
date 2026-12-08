# Auditoria das técnicas para o Teste Lite de Colisão

Data: 08/12/2026

Branches comparadas:
- `feat/dev-pause-menu`: base de jogo usada pelo trabalho anterior.
- `benchmark/local-technique-matrix`: matriz experimental mais ampla, com os solvers e parâmetros de comportamento.
- `feat/collision-freeze-sleep-wake`: experimento separado de Collision Freeze / Sleep-Wake.
- `benchmark/definitive-collision-supertest-current`: protótipo do superteste isolado anterior.

## Conclusão executiva

O código contém várias técnicas diferentes de movimentação de multidões, mas nem todas são algoritmos de colisão física. A lista que apareceu na conversa anterior misturava:
1. resolução posicional de contatos;
2. prevenção/evitação por velocidade (steering);
3. modelos de pressão/densidade para movimentação coletiva;
4. estrutura de busca espacial;
5. otimizações de frequência/atividade.

Esses grupos não podem ser apresentados como se fossem todos solvers de colisão equivalentes. O Teste Lite deve preservar a separação dos grupos e nunca chamar uma técnica de "colisão sólida" quando ela só altera a velocidade ou tenta evitar o contato.

## Inventário auditado

### A. Resolução posicional / contato físico

| Técnica / modo | Evidência no código | Situação real | Classificação para o Lite |
|---|---|---|---|
| Correção posicional atual (kernel legado) | `collision_correction_from` | Procura vizinhos no Spatial Hash, seleciona até N vizinhos próximos e soma correções posicionais. | Incluir como referência/base, com nome honesto. |
| PBD | `CrowdSolver::Pbd`; loop de iterações na etapa de colisão | Usa o mesmo kernel de correção posicional legado, repetido pelo número configurado de iterações. Não há um solver PBD independente implementado no momento. | Incluir como variante iterativa do kernel, não como algoritmo independente. |
| HardBody | `CrowdSolver::HardBody` | Também chama `collision_correction_from`; muda para 8 iterações e permite até `MAX_BEHAVIOR_NEIGHBORS` (16) vizinhos em vez do limite configurável padrão. | Incluir como perfil mais rígido/mais iterativo do mesmo kernel; não rotular como solver independente. |
| PBD + SPH (`PbdSph`) | Resposta SPH na etapa de velocidade + PBD na etapa de correção | Combina pressão/viscosidade SPH para alterar velocidade com o kernel posicional PBD compartilhado. | Incluir apenas como híbrido, identificado como duas etapas diferentes. |

**Achado importante:** PBD, HardBody e a correção posicional de referência não são três implementações independentes. Todos convergem para `collision_correction_from`. A diferença está principalmente em iterações e limite de vizinhos. O relatório precisa refletir isso.

### B. Prevenção / separação baseada em velocidade

| Técnica / modo | Evidência no código | Situação real | Classificação para o Lite |
|---|---|---|---|
| Steering + Separation | `CrowdSolver::Steering` e `separation_direction_from` | Altera a velocidade desejada com base nos vizinhos. Não resolve necessariamente sobreposições já existentes. | Grupo separado de prevenção/separação. |
| Separation Continuous | `SeparationMode::Continuous` | Considera vizinhos dentro do raio de separação configurado. | Variante do Steering. |
| Separation OverlapOnly | `SeparationMode::OverlapOnly` | Aplica separação somente dentro do diâmetro de colisão. Continua sendo steering, não correção posicional sólida. | Variante do Steering. |
| Soft Separation | `soft_separation`, zona morta e suavização temporal | Resposta de separação por penetração efetiva, com média e suavização. Não é um solver de contato físico. | Variante do Steering, opcional em grupo próprio. |
| ORCA Inspired | `orca_inspired_velocity_from` | Calcula uma velocidade de evitação aproximada a partir dos vizinhos. | Grupo de prevenção; não é resolução física. |
| ORCA/RVO2 | `orca_rvo2_velocity_from`, restrições ORCA e programas lineares | Implementação local de evitação por velocidade com linhas de restrição. O código não demonstra equivalência certificada com a biblioteca/projeto oficial RVO2. | Grupo de prevenção; identificar como implementação ORCA/RVO2 do projeto, sem alegar conformidade oficial. |

### C. Pressão / densidade / movimento coletivo

| Técnica | Evidência no código | Situação real | Classificação para o Lite |
|---|---|---|---|
| SPH | `sph_crowd_response_from` | Calcula respostas de pressão e viscosidade para modificar velocidade. Não aplica, por si só, correção posicional sólida. | Grupo de movimento por pressão/densidade. |
| Density Pressure | `CrowdSolver::DensityPressure` | Reutiliza a resposta SPH, usando a componente de pressão e ignorando viscosidade. | Variante de SPH, não algoritmo independente de contato. |
| Aggregate Dynamics | `aggregate_crowd_response_from` | Estima fluxo local e pressão/densidade da vizinhança para alterar velocidade. | Modelo coletivo de movimento. |
| Continuum Congestion | `CrowdSolver::ContinuumCongestion` | Usa gradiente de densidade para alterar velocidade. | Modelo coletivo de movimento. |
| Aggregate UIC | `rebuild_aggregate_uic_grid` e `aggregate_uic_velocity_from` | Constrói grade agregada, pressão unilateral e gradiente; combina resposta de fluxo, pressão e separação local. Comentário do código o descreve como inspirado em UIC, não reprodução integral de solver acadêmico. | Modelo coletivo de movimento; não é colisão sólida. |

### D. Estrutura de busca

| Técnica | Evidência no código | Situação real | Classificação para o Lite |
|---|---|---|---|
| Spatial Hash | `spatial_buckets`, `rebuild_spatial_hash` | Organiza zumbis por células para consultas locais. Não resolve nem evita colisões sozinho. | Infraestrutura comum a todos os casos; medir seu custo separadamente, não tratá-lo como solver concorrente. |
| Busca amostrada / limite de candidatos por bucket | `MAX_NEIGHBOR_CANDIDATES_PER_BUCKET` e `neighbor_sample_start` | Limita o número de entidades inspecionadas em buckets densos. Pode deixar de encontrar vizinhos relevantes. | Parâmetro de broad-phase/narrow-phase; manter igual entre comparações ou criar experimento separado. |

### E. Otimizações de frequência / atividade (fora do teste de colisão isolado)

| Técnica | Evidência / branch | Situação real | Destino |
|---|---|---|---|
| Stuck Detection | `stuck_detection_enabled` em `benchmark/local-technique-matrix` | Detecta zumbis bloqueados; não é solver de colisão. | Benchmark separado de atividade. |
| Sleep/Wake | `sleep_wake_enabled`, estados/timers e testes em `benchmark/local-technique-matrix` | Reduz atualizações e reativa entidades sob condições definidas. | Benchmark separado de atividade, executando o caminho real de update. |
| Staggered Updates | `staggered_updates_enabled` | Distribui atualizações entre ticks. | Benchmark separado de frequência. |
| Staggered Wake | `stuck_wake_staggered` | Distribui verificações de wake. | Benchmark separado de frequência. |
| Event-driven Movement | `event_driven_movement` | Reutiliza direção/steering até ocorrer evento de invalidação. | Benchmark separado de movimentação/frequência. |
| Cell Capacity | `cell_capacity_enabled` e `capacity_aware_direction_from` | Penaliza células de destino congestionadas; altera escolha de direção/destino local. | Benchmark de navegação/movimento, não colisão. |
| Collision Freeze | `feat/collision-freeze-sleep-wake` | Experimento de congelamento/sono que preserva posição e hitbox e faz wake localizado. Não está presente na base `feat/dev-pause-menu` auditada. | Benchmark separado; requer portar e validar isoladamente antes de medir. |

## Variantes que não devem ser contadas como algoritmos independentes

- PBD 1/2/4 iterações: mesma rotina de correção com quantidades diferentes de iterações.
- HardBody 8 iterações: mesmo kernel posicional, com limite de vizinhos maior e 8 iterações.
- Density Pressure: reutiliza a componente de pressão do cálculo SPH.
- PBD + SPH: combinação do steering/pressão SPH com a resolução posicional PBD; é híbrido, não um terceiro solver físico independente.
- Separation Continuous, OverlapOnly e Soft Separation: modos/variantes de steering.
- ORCA Inspired e ORCA/RVO2: dois caminhos de prevenção por velocidade, não correção de penetração.
- Aggregate Dynamics, Continuum Congestion e Aggregate UIC: métodos de movimento coletivo, não resolução de contato rígido.

## O que a auditoria recomenda para o Teste Lite

Para respeitar a exigência de que o teste seja **apenas sobre colisão**, recomendo duas trilhas separadas dentro do mesmo relatório ou em runners distintos:

### Trilha 1 — colisão física / resolução de contato
1. Colisão desativada (controle negativo).
2. Detecção sem resolução (controle de custo, se o código permitir separar).
3. Correção posicional atual (referência).
4. PBD com número de iterações configurável (identificado como variante do kernel atual).
5. HardBody (perfil de 8 iterações / 16 vizinhos, também identificado como variante).
6. PBD + SPH (híbrido, com os tempos de steering/pressão e resolução separados).

### Trilha 2 — prevenção / movimento local sem navegação
1. Steering + Separation Continuous.
2. Steering + Separation OverlapOnly.
3. Soft Separation.
4. ORCA Inspired.
5. ORCA/RVO2.
6. SPH.
7. Density Pressure.
8. Aggregate Dynamics.
9. Continuum Congestion.
10. Aggregate UIC.

A Trilha 2 não pode ser chamada de teste de colisão sólida: ela mede prevenção, pressão e movimento coletivo sob velocidades de entrada idênticas e controladas, sem Flow Field ou pathfinding. Sua qualidade deve ser avaliada por contatos/penetração residual, atravessamentos e fluxo, não apenas por tempo.

### Infraestrutura comum
- Usar a mesma implementação/configuração de Spatial Hash em todos os casos comparáveis.
- Registrar o limite de amostragem de candidatos; não alterar esse limite entre solvers na mesma comparação.
- Ter um controle de busca exaustiva apenas como referência de qualidade em populações pequenas, se couber no escopo. Não usar busca quadrática como concorrente obrigatório em 100 mil zumbis.

### Fora do escopo do Lite
- Collision Freeze, Sleep/Wake, Stuck Detection, Staggered Updates/Wake e Event-driven Movement.
- Cell Capacity, Flow Field, hierarquia de setores/portais e navegação.
- Renderização, FPS da janela e GPU; esses pertencem a um benchmark integrado posterior.

## Lacunas e riscos encontrados

1. **Não existe uma família de solvers físicos independentes no código atual.** A única resolução posicional é o kernel `collision_correction_from`, com perfis/iterações diferentes.
2. **A correção atual amostra candidatos:** cada bucket consultado pode inspecionar no máximo 8 entradas. Em compactação extrema, isso pode omitir contatos.
3. **A correção considera até N vizinhos próximos:** normalmente o limite configurável, e 16 no perfil HardBody. Isso também pode omitir contatos em alta densidade.
4. **A correção posicional é calculada em snapshot e aplicada depois:** as iterações reconstroem o Spatial Hash entre passes. Isso não equivale automaticamente a um solver de corpos rígidos completo.
5. **PBD não está implementado como algoritmo acadêmico independente:** o nome atual representa iterações do kernel de correção legado.
6. **SPH/pressão/ORCA/aggregate são executados na fase de cálculo de velocidade:** medi-los num runner collision-only que desliga steering produziria resultado falso ou custo zero.
7. **Collision Freeze está numa branch separada:** não deve ser marcado como disponível na base atual sem portabilidade e validação.
8. **A branch `benchmark/definitive-collision-supertest-current` tem auditoria anterior de compilação e semântica:** o runner anterior não deve ser reutilizado sem verificar o estado atual e corrigir os problemas conhecidos.

## Evidências de código

- `benchmark/local-technique-matrix/src/zombies.rs`: enum `CrowdSolver` e `SeparationMode`; despacho de velocidades em `CrowdSolver::Steering`, `Sph`, `DensityPressure`, `OrcaInspired`, `OrcaRvo2`, `AggregateDynamics`, `AggregateUic`, `ContinuumCongestion`; etapa posicional compartilhada para `Pbd`, `PbdSph` e `HardBody`; `collision_correction_from`; métodos de SPH, ORCA e grade UIC.
- `feat/dev-pause-menu/src/zombies.rs`: mesma estrutura de solvers e kernel posicional compartilhado.
- `feat/collision-freeze-sleep-wake/src/zombies.rs`: lógica adicional de Collision Freeze e wake localizado, ausente da base de jogo.
- `benchmark/definitive-collision-supertest-current/docs/COLLISION_SUPERTEST_AUDIT_PHASE1.md`: registra problemas de semântica, medição e ausência de contadores exatos do runner anterior.

## Decisão da auditoria

A lista de técnicas da conversa está agora classificada. **Não é correto colocar todos os nomes numa única tabela de "algoritmos de colisão" e declarar um vencedor.** O Teste Lite pode manter o escopo de colisão, desde que separe resolução física de prevenção/movimento local, compartilhe as mesmas condições e deixe explícito o que cada trilha realmente mede.

Esta auditoria não altera o comportamento do jogo nem integra branches. Nenhuma branch foi mesclada.
