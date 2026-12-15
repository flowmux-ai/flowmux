// SPDX-License-Identifier: GPL-3.0-or-later
// The planner chooses the ACP model. Each role independently selects a
// complete variant name for the CLI, including its reasoning level.
export function roleSettings(catalog, model, previous) {
  const roles = catalog?.orchestrator
  const planner = roles?.planner.find((p) => p.id === model)
  if (!planner) return
  const executor =
    roles.executor.find((e) => e.levels.some((v) => v.id === previous?.executor)) ||
    roles.executor.find((e) => e.preferred) ||
    roles.executor[0]
  return {
    planner: planner.levels.find((v) => v.id === previous?.planner)?.id || planner.current,
    executor: executor.levels.find((v) => v.id === previous?.executor)?.id || executor.current,
  }
}
