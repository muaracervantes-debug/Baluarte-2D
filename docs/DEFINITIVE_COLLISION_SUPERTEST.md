# Superteste definitivo de colisão — Baluarte 2D

## Status

- Documento de especificação do benchmark.
- Esta branch parte de `feat/collision-freeze-sleep-wake` para preservar o material experimental de colisão.
- Este documento **não afirma que todas as técnicas estejam prontas, corretas ou ativadas no jogo**.
- A implementação executável do superteste ainda precisa ser construída e validada contra esta especificação.
- Não integrar automaticamente esta branch à `main`; revisar o código e os resultados primeiro.

## Objetivo e escopo

Medir exclusivamente o custo e a qualidade dos sistemas locais de interação entre zumbis: busca de vizinhos, detecção de contato/sobreposição, prevenção de sobreposição, resolução de contatos e otimizações dessas etapas.

Ficam fora deste benchmark: Flow Field, navegação hierárquica, Portal Navigation, planejamento de rotas, escolha de destino e qualidade da navegação global. A movimentação voluntária só pode ser usada como uma entrada controlada no cenário de pressão; o algoritmo de navegação não pode variar entre casos.

## Inventário auditado no código experimental

O código em `src/zombies.rs` da branch de origem contém um enum `CrowdSolver` com:

- `Steering`: repulsão/separação local.
- `Pbd`: Position Based Dynamics.
- `Sph`: resposta baseada em Smoothed Particle Hydrodynamics.
- `PbdSph`: combinação PBD + SPH.
- `OrcaInspired`: aproximação inspirada em ORCA; não deve ser apresentada como ORCA/RVO2 completo.
- `OrcaRvo2`: implementação experimental identificada como ORCA/RVO2.
- `DensityPressure`: resposta baseada em densidade/pressão.
- `AggregateDynamics`: dinâmica agregada.
- `ContinuumCongestion`: modelo contínuo de congestionamento.
- `AggregateUic`: modelo agregado inspirado em UIC. Os comentários do código esclarecem que é inspirado em UIC, não uma reprodução integral do método acadêmico.
- `HardBody`: contatos sólidos com restrições posicionais iterativas, sem repulsão de steering.

O enum separado `SeparationMode` contém `Continuous`, `OverlapOnly` e `Disabled`. São modos de separação, não solvers independentes.

### Otimizações e parâmetros auditados

- Spatial Hash: estrutura broad-phase para localizar candidatos próximos; não é, por si só, um solver.
- Soft Separation: suavização temporal da resposta de separação.
- Stuck Detection: detecção de entidades persistentemente bloqueadas.
- Sleep/Wake e Stuck Sleep: suspensão/reativação de atualizações.
- Collision Freeze: congela zumbis bloqueados mantendo-os registrados como sólidos no Spatial Hash; disponível na branch experimental de origem.
- Staggered Updates: distribui trabalho de atualização entre frames.
- Staggered Wake: distribui verificações de reativação.
- Cell Capacity: penalização de movimento em células congestionadas, com parâmetros de início suave, limite rígido e penalidade.
- Event-driven movement: atualização orientada a eventos; otimização de atualização, não algoritmo de colisão.

`cell_capacity_hard_5` não foi encontrado como identificador literal. O código possui `cell_capacity_hard_limit` configurável; testar limite 5 é uma configuração dessa técnica, não uma implementação distinta.

## Categorias do benchmark

Não comparar todos os itens como se fossem algoritmos equivalentes.

### Grupo A — referência e métodos de resposta

1. Referência real da branch oficial `main`, identificada por inspeção do código antes de iniciar a implementação do runner. Não presumir que seja colisão sólida.
2. Steering/separação contínua.
3. Overlap-only.
4. PBD.
5. SPH.
6. PBD + SPH.
7. ORCA-inspired.
8. ORCA/RVO2.
9. Density Pressure.
10. Aggregate Dynamics.
11. Continuum Congestion.
12. Aggregate UIC.
13. HardBody.
14. Separação desativada, como controle negativo.
15. Resolução de contato desativada, como controle negativo, se existir caminho independente no código.

Cada caso deve alterar apenas o solver/modo sob teste. Todos os demais parâmetros devem permanecer idênticos e ser gravados no JSON.

### Grupo B — otimizações broad-phase e frequência

Avaliar isoladamente, sempre sobre uma referência funcional e sem alterar o solver:

- Spatial Hash versus busca de referência/controle, quando tecnicamente viável.
- Collision Freeze ligado/desligado.
- Sleep/Wake ligado/desligado.
- Stuck Detection ligado/desligado.
- Staggered Updates ligado/desligado.
- Staggered Wake ligado/desligado.
- Event-driven movement ligado/desligado.
- Cell Capacity desligado, limite rígido 5 e outros limites relevantes documentados.

Não combinar otimizações antes de conhecer seu efeito individual. Spatial Hash deve ser avaliado como busca de candidatos, não como resolução de colisão.

### Grupo C — combinações

Combinar apenas os melhores métodos do Grupo A com as otimizações aprovadas/promissoras do Grupo B. Usar uma matriz reduzida e explícita; não gerar todas as combinações possíveis sem critério.

## Cenários

Todos os cenários devem usar população, semente, geometria e posições iniciais determinísticas. A simulação não pode gerar zumbis espontaneamente.

1. **Compactação estática:** 100.000 zumbis em uma formação compacta, encostados. Sem velocidade voluntária, navegação ou alteração de destino. Medir busca/detecção e custo de manter contatos. Este cenário não substitui o teste de resolução sob pressão.
2. **Sobreposição inicial controlada:** 100.000 zumbis posicionados com penetração conhecida. Medir se e quanto o solver corrige as sobreposições, sem movimento voluntário.
3. **Pressão frontal:** zumbis recebem a mesma velocidade de entrada controlada e são impedidos de avançar por uma barreira/crowd compacto. A navegação permanece desligada.
4. **Gargalo:** fluxo de entrada idêntico contra uma passagem estreita. Medir contatos, estabilidade e throughput local.
5. **Pressão contra parede:** entrada controlada contra uma parede sólida, sem planejamento de rota.
6. **Campo aberto:** população distribuída e movimento de entrada simples, usado para medir o custo-base sem compactação.

O cenário principal é Compactação estática. Pressão frontal e sobreposição inicial são indispensáveis para evitar que um método pareça eficiente simplesmente por não executar resolução.

## Testes de isolamento de custo

Executar controles com população e renderização equivalentes:

1. Renderização ligada, simulação local desligada.
2. Renderização ligada, Spatial Hash/broad-phase ativo, detecção desligada quando possível.
3. Broad-phase + detecção de contato, sem correção/resolução.
4. Broad-phase + detecção + resolução.
5. Simulação sem renderização, para medir o custo puro da simulação.
6. Benchmark integrado com renderização, para medir o resultado real no jogo.

Se o código não permitir desligar uma etapa independentemente, implementar um controle explícito ou registrar a limitação. Não inferir o custo de detecção a partir do tempo total de atualização.

## Protocolo temporal

### Rodada padrão — todas as configurações

- Build Release.
- 30 segundos de aquecimento por execução, excluídos das métricas.
- 60 segundos de medição por execução.
- 5 repetições por configuração.
- Reinicializar cenário, população, semente e estado do solver entre repetições.
- Fazer limpeza completa entre casos.
- Alternar/rotacionar a ordem dos casos entre repetições para reduzir viés térmico.
- Registrar tempo real de parede e tempo simulado. A medição deve durar 60 segundos de relógio, não apenas 60 segundos simulados, especialmente quando o jogo está lento.

Tempo nominal por configuração: 7 min 30 s de aquecimento + medição, sem contar preparação e limpeza.

### Validação final — finalistas

- 60 segundos de aquecimento.
- 5 minutos de medição.
- 3 repetições.
- Mesmo hardware, resolução, build, configurações e condições.
- Repetir também o cenário de maior pressão e o cenário estático.

## Condições controladas

- Executar todos os casos na mesma máquina e na mesma versão de build.
- Registrar commit SHA, perfil Release, sistema operacional, CPU, RAM, GPU, resolução, modo de janela, VSync e limites de FPS.
- Manter o VSync e o limitador de FPS iguais entre casos; preferir VSync desligado e sem limitador para medir capacidade, desde que isso seja mantido em todas as execuções.
- Desativar spawn natural, ciclo dia/noite e sistemas não relacionados.
- Usar a mesma semente e exatamente o mesmo layout.
- Não permitir que coleta de métricas excessiva se torne o gargalo. Medir seu próprio custo e usar amostragem consistente.
- Rodar os testes funcionais automatizados antes da bateria. Se falharem, marcar a configuração como inválida, não como lenta.

## Métricas obrigatórias

### Desempenho

- FPS médio, mediano, P05/P95.
- Tempo por frame médio, mediano, P95, P99 e máximo.
- Tempo de CPU por etapa.
- CPU total, RAM e GPU, com método/fonte de coleta identificado.
- Tempo de preparação, aquecimento, medição e coleta de diagnóstico.

### Trabalho de colisão

- Número de pares candidatos gerados pela broad-phase.
- Número de pares únicos efetivamente testados.
- Número de contatos/sobreposições detectados.
- Número de correções posicionais/impulsos aplicados.
- Número médio e máximo de vizinhos por zumbi.
- Número de atualizações de solver/iterações.
- Quantidade de zumbis dormindo, congelados, acordados e reativados.
- Tempo separado de Spatial Hash, detecção, resolução e sleep/wake.

### Qualidade e correção

- Sobreposição residual: contagem, média, P95 e máxima profundidade.
- Zumbis que atravessaram outros zumbis ou obstáculos.
- Zumbis presos/sem progresso.
- Oscilação ou tremor de posição.
- Deslocamento total e throughput nos cenários de pressão.
- Violações de hitbox/contato e falhas funcionais.

FPS alto não aprova um método que deixa zumbis atravessarem uns aos outros ou que não corrige contatos exigidos pelo cenário.

## Saída e relatório

Gerar um JSON por execução e um manifesto consolidado da bateria. O relatório deve conter:

- Versão do schema.
- Commit SHA e configuração completa.
- Cenário, solver, otimizações e parâmetros.
- Tempos de aquecimento e medição.
- Repetição e status.
- Métricas brutas e agregadas.
- Erros e motivo de invalidação.
- Classificação final por técnica e cenário.

Não salvar um registro JSON gigante por frame sem necessidade. Guardar amostras agregadas por segundo e estatísticas completas por execução; manter dados brutos de frame apenas quando forem necessários para diagnosticar lentidão.

## Classificação

- **Aprovada:** melhora repetível, qualidade de colisão correta e sem regressões relevantes.
- **Promissora:** melhora ou benefício claro em um cenário, mas exige validação/combinação adicional.
- **Neutra:** diferença dentro da variabilidade das repetições.
- **Reprovada:** piora consistente, falha funcional ou qualidade de contato inaceitável.
- **Inconclusiva:** execução inválida, variabilidade excessiva ou métricas insuficientes.

Comparar medianas das repetições e também dispersão/intervalos. Não declarar vencedor por uma única execução ou apenas pelo FPS médio.

## Critérios de conclusão

O superteste só pode ser considerado concluído quando:

1. Todas as técnicas encontradas foram classificadas como implementadas, incompletas, não disponíveis ou inválidas, com evidência no código.
2. A referência da `main` foi identificada sem presumir colisão sólida.
3. Os controles de renderização, broad-phase, detecção e resolução foram validados.
4. Todos os casos válidos concluíram as 5 repetições padrão.
5. Os finalistas concluíram a validação longa.
6. Os relatórios JSON permitem reproduzir e comparar cada resultado.
7. A conclusão separa claramente solver, broad-phase e otimizações de frequência.

## Pendências antes de implementar o runner

- Confirmar o comportamento real da branch `main` e nomear a referência com precisão.
- Verificar quais variantes de `CrowdSolver` estão realmente ligadas a caminhos executáveis e se há dependências/combinações entre elas.
- Verificar se o benchmark atual de Collision Freeze usa configurações idênticas exceto pela opção de freeze.
- Adicionar métricas/counters de pares candidatos, pares testados e sobreposição residual, caso ainda não existam.
- Implementar controles independentes para broad-phase, detecção e resolução.
- Criar o executável do superteste sem alterar os benchmarks existentes F6–F9.


> **Base de implementação atualizada:** esta especificação está sendo portada para `feat/dev-pause-menu`, a branch de jogo mais recente identificada na auditoria de 08/12/2026. A branch `main` contém apenas README e workflow, portanto não é uma base válida para compilar o jogo. A implementação Collision Freeze permanece fora desta base e não será considerada parte do jogo atual até ser portada e validada separadamente.


---

## Implementação — Fase 1 (colisão isolada)

A primeira implementação executável está em `src/bin/definitive_collision_supertest.rs`.

### O que já está coberto

- Entrada de benchmark `ZombieCrowd::benchmark_collision_only_step`: executa Spatial Hash e resolução posicional, sem steering, navegação, integração de movimento voluntário ou renderização.
- Cada chamada força todos os zumbis vivos a serem elegíveis para colisão, ignorando o escalonamento de colisão usado pelo jogo normal.
- Layout determinístico compacto (espaçamento de 8 unidades) e layout de sobreposição inicial total (espaçamento zero).
- Pressão externa controlada e determinística, sem steering: parede sólida, gargalo de três células e campo aberto de controle. O relatório registra quantos zumbis cruzaram o eixo da parede.
- Controle Spatial Hash only (colisão desligada), referência Steering com um passe, PBD com 1/2/4 iterações e HardBody com 8 iterações.
- Aquecimento executado em uma população descartável; a população medida é recriada para que o aquecimento não elimine a sobreposição inicial.
- Repetições independentes, medição por tempo real, resumo de tempo total/Spatial Hash/colisão e métricas amostradas de qualidade.
- JSON parcial gravado após cada caso, para preservar resultados se uma bateria for interrompida.

### Comandos

Build recomendado:

```powershell
cargo build --release --bin definitive_collision_supertest
```

Bateria padrão (100 mil zumbis, 30 s de aquecimento, 60 s de medição, 5 repetições, dois cenários):

```powershell
cargo run --release --bin definitive_collision_supertest
```

Execução curta para validar a instalação:

```powershell
cargo run --release --bin definitive_collision_supertest -- --zombies 1000 --warmup-seconds 1 --measure-seconds 2 --repetitions 1 --scenario compact --output target/collision-smoke.json
```

Argumentos disponíveis: `--zombies`, `--warmup-seconds`, `--measure-seconds`, `--repetitions`, `--scenario all|compact|overlap|wall|gate|open`, `--threads` e `--output`.

### Limitações conhecidas — não chamar esta fase de superteste concluído

1. As métricas de vizinhos e sobreposição de `behavior_metrics` são amostradas, não contadores exatos da população inteira.
2. Ainda não há contadores exatos de pares únicos testados, contatos detectados e correções aplicadas.
3. A implementação mede custo do Spatial Hash e do bloco de colisão, mas ainda não separa broad-phase, narrow-phase e resolução em três tempos independentes.
4. A comparação atual cobre apenas métodos que realmente alteram a etapa posicional de colisão no código desta branch: um passe, PBD e HardBody. SPH, ORCA, Aggregate Dynamics, Continuum Congestion e UIC são caminhos de comportamento/steering e não devem ser rotulados como solvers de colisão neste teste isolado.
5. Collision Freeze, Sleep/Wake, Staggered Updates, Event-driven Movement e outras otimizações que não estão presentes nesta base não são simuladas nem incluídas como resultados.
6. Esta fase não mede renderização, FPS da janela, GPU, CPU total ou RAM do processo. Ela mede a etapa de simulação isolada.
7. Ainda faltam um cenário de pressão frontal sem obstáculo, métricas exatas de contatos/correções e separação dos custos broad-phase/narrow-phase/resolução.

Portanto, esta é uma primeira bateria reproduzível de colisão isolada, não uma conclusão sobre a melhor técnica nem a implementação integral de todos os itens da especificação.


**Atualização de escopo:** os cenários de parede, gargalo e campo aberto agora usam uma força externa constante aplicada diretamente ao deslocamento, sem ativar steering ou navegação. O gargalo tem abertura de três células de navegação. Isso testa pressão mecânica simplificada, não o comportamento de fluxo emergente de um solver de navegação.


## Timing semantics update (2026-12-08)

The collision-only instrumentation now reports three non-overlapping phase timers:
- `spatial_hash_ms`: initial Spatial Hash build plus rebuilds between solver iterations (broad-phase construction).
- `collision_narrow_phase_ms`: per-zombie local bucket lookup, candidate sampling, distance tests, and nearest-contact selection. It excludes Spatial Hash rebuilds.
- `collision_resolution_ms`: positional correction calculation and application, including the walkability check before committing each corrected position.
- `collision_ms`: compatibility aggregate equal to `collision_narrow_phase_ms + collision_resolution_ms`; do not add it again to the two component fields.
- `total_update_ms`: complete isolated step, including hash, collision phases, and benchmark-step overhead.

The collision kernel was split into `collision_contacts_from` and `collision_resolution_from`. The production `collision_correction_from` wrapper still invokes both in sequence, preserving its call contract. The isolated benchmark stores contact scratch in a reusable per-zombie buffer so the phase boundary does not require allocating a contact vector every tick.

The timers are measured around whole serial/parallel phases, not per zombie. This avoids injecting an `Instant` call into each worker iteration. The narrow-phase timer includes the cost of reading the Spatial Hash buckets and testing the sampled candidates; only hash construction itself is classified as broad-phase timing.
