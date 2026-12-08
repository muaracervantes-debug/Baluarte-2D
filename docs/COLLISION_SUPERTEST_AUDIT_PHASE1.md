# Auditoria técnica — superteste de colisão fase 1

Data: 2026-12-08  
Branch auditada: `benchmark/definitive-collision-supertest-current`  
Base do PR #13: `feat/dev-pause-menu`  
Commit auditado: `d992a8c11778b469cea6a80cabb18ff8e1a698a7`

## Resultado

A fase 1 é útil como protótipo de medição isolada, mas ainda não deve ser usada para declarar qual técnica de colisão é melhor. A CI confirma compilação e smoke test; isso não valida a equivalência dos métodos nem a qualidade física das métricas.

## Achados que precisam ser corrigidos antes de ampliar a bateria

### 1. Os casos atuais não representam algoritmos de colisão independentes

Em `src/zombies.rs`, os caminhos executados por `benchmark_collision_only_step` chamam o mesmo núcleo `collision_correction_from`. O núcleo busca vizinhos, escolhe até N vizinhos mais próximos e calcula correções posicionais. O enum `CrowdSolver` altera principalmente o número de iterações e, no caso `HardBody`, o limite de vizinhos.

Consequências:
- `steering_collision_one_pass` não mede steering: o runner define `separation_mode = Disabled` e executa a correção posicional.
- PBD 1/2/4 e HardBody 8 compartilham o mesmo kernel de correção; não são quatro algoritmos independentes.
- O benchmark atual compara configurações de um mesmo mecanismo posicional, não uma matriz completa de solvers distintos.

A nomenclatura e o relatório precisam deixar isso explícito. Não devemos apresentar o caso de um passe como Steering nem afirmar que PBD, HardBody e o caso de um passe usam implementações independentes.

### 2. Sleep/Wake não está sendo exercitado pelo benchmark isolado

O runner chama `benchmark_collision_only_step`, que força `collision_due = alive` para todos os zumbis em cada chamada. Ele também não executa o caminho normal de atualização que detecta bloqueio, coloca zumbis para dormir e agenda wake-ups.

Portanto, ligar `stuck_sleep_enabled` nessa configuração não seria um teste válido de Sleep/Wake. Para avaliar essa otimização, precisamos de um benchmark de frequência/atualização separado, com movimento e bloqueio controlados, no qual o mecanismo real de sleep/wake seja executado e possamos verificar:
- quantos zumbis entram em sleep;
- quantos continuam evitando/recebendo contatos enquanto dormem;
- latência e correção do wake;
- zumbis presos ou atravessando outros;
- custo de atualização poupado.

### 3. Collision Freeze não está presente na branch-base do PR

A implementação experimental existe em `feat/collision-freeze-sleep-wake`, mas não em `feat/dev-pause-menu`, que é a base do PR #13. Ela não pode ser incluída ou avaliada simplesmente adicionando um parâmetro ao runner. Primeiro precisa ser portada com revisão de estado, manutenção no Spatial Hash, wake-up e segurança de contatos.

Não portaremos a branch experimental inteira às cegas. Vamos comparar os trechos específicos e trazer a técnica de forma isolada, se a auditoria confirmar que é compatível.

### 4. Separação dos tempos por fase

**Corrigido na atualização de 08/12/2026.** O benchmark agora mede:
1. `spatial_hash_ms`: construção/reconstrução do Spatial Hash;
2. `collision_narrow_phase_ms`: consulta dos buckets, amostragem de candidatos, teste geométrico e seleção dos contatos;
3. `collision_resolution_ms`: cálculo e aplicação das correções posicionais;
4. `total_update_ms`: etapa isolada completa.

`collision_ms` permanece por compatibilidade e é a soma dos dois campos de colisão. Não deve ser somado novamente com narrow-phase e resolução. Os cronômetros envolvem fases completas, sem instrumentação por zumbi. A consulta de buckets pertence ao narrow-phase; broad-phase aqui significa construção do índice espacial.

### 5. Ainda não existem contadores exatos de trabalho ou qualidade

`behavior_metrics` amostra no máximo 4.096 zumbis para estatísticas locais. Isso serve como diagnóstico aproximado, não como contagem exata de pares/contactos para 100 mil agentes.

Precisamos de contadores exatos ou de uma estratégia de agregação paralela sem contenção excessiva para:
- candidatos examinados;
- pares únicos avaliados (evitando contar i-j e j-i duas vezes);
- contatos/sobreposições detectados;
- correções aplicadas;
- sobreposição residual (contagem, média, P95 e máxima);
- vizinhos por zumbi e máximos.

A instrumentação precisa ser comparada com uma execução sem diagnóstico para medir seu overhead.

### 6. A ordem dos casos é fixa

O runner executa cenários e casos sempre na mesma ordem. Isso pode favorecer ou prejudicar casos por aquecimento, temperatura e estado de energia da máquina. A bateria padrão deve rotacionar/deterministicamente embaralhar a ordem por repetição e registrar a ordem usada.

### 7. O teste de pressão é uma entrada cinemática controlada, não uma simulação de força emergente

`benchmark_collision_pressure_step` desloca diretamente todos os zumbis por um vetor fixo e então chama a etapa de colisão. Isso é útil para reproduzir pressão externa sem navegação, mas não mede dinâmica de movimento, steering, aceleração ou fluxo emergente. O relatório deve continuar chamando isso de pressão/deslocamento externo controlado.

## Inventário e separação de categorias

Na branch experimental `feat/collision-freeze-sleep-wake`, o código contém os campos de configuração de Sleep/Wake e Collision Freeze. Na base atual, `feat/dev-pause-menu`, há Stuck Sleep e Staggered Wake, mas não a implementação de Collision Freeze.

As categorias devem continuar separadas:

- **Broad-phase:** Spatial Hash.
- **Detecção/narrow-phase:** busca de candidatos e teste de distância/sobreposição.
- **Resolução posicional:** kernel atual de correção, PBD/HardBody conforme realmente implementados.
- **Steering/comportamento:** Steering, ORCA/RVO2, Density Pressure, Aggregate Dynamics, Continuum Congestion e Aggregate UIC; só entram em testes integrados de comportamento quando o benchmark executar seus caminhos reais.
- **Otimizações de frequência/atividade:** Sleep/Wake, Stuck Detection, Staggered Updates/Wake e Collision Freeze.
- **Planejamento/navegação:** Flow Field, setores e portais; fora do superteste de colisão.

## Próxima sequência de implementação

1. Corrigir nomes e metadados da fase 1 para refletir o kernel posicional realmente medido.
2. Separar os cronômetros em etapas não sobrepostas.
3. Implementar contadores exatos de candidatos, pares únicos, contatos e correções; adicionar validação de sobreposição residual.
4. Criar testes funcionais pequenos e determinísticos para provar que cada controle liga/desliga a etapa pretendida.
5. Construir um benchmark separado para otimizações de frequência, executando o caminho real de atualização. Sleep/Wake não será avaliado no runner collision-only.
6. Auditar e portar Collision Freeze isoladamente, se os invariantes do código permitirem.
7. Só depois ampliar a matriz de métodos e rodar a bateria longa de 100 mil zumbis.

## Decisão

A fase 1 passa como smoke/primeiro instrumento de simulação isolada, mas fica **inconclusiva para classificar técnicas** até corrigir os itens 1, 2, 4 e 5. Sleep/Wake e Collision Freeze exigem uma segunda família de benchmark, não uma opção artificial no runner atual.

O PR #13 continua draft e não deve ser mesclado na `main` nesta etapa.


## Atualização — separação real das fases (08/12/2026)

A função de colisão foi dividida em duas operações: `collision_contacts_from` seleciona contatos a partir do Spatial Hash; `collision_resolution_from` calcula a correção posicional. O caminho de produção mantém um wrapper que executa as duas operações em sequência. O benchmark usa um buffer reutilizável por zumbi e mede cada fase separadamente. O JSON agora inclui resumos de `collision_narrow_phase_ms` e `collision_resolution_ms`, mantendo `collision_ms` como agregado compatível.

Esta alteração separa os custos temporais, mas não implementa ainda contadores exatos de pares candidatos/únicos, contatos, correções ou sobreposição residual. Esses itens continuam pendentes antes de classificar as técnicas.
