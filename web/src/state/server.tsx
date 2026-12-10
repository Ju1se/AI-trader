import { type ReactNode, createContext, useContext, useMemo } from 'react';
import { api } from '../api/client.ts';
import type { Health, StateRow, TaskType } from '../api/types.ts';
import { useResource } from './resource.ts';

// What the server says about itself, loaded once for every page: its health (database,
// model, development endpoints, auto-advance), the task types with their limits, and the
// table of states with their labels (docs/api.md: never write the state names into pages).

export interface Server {
  health: Health | undefined;
  states: StateRow[];
  taskTypes: TaskType[];
  /** Task type to its configuration admin, who may not approve under it. */
  admins: Record<string, string>;
  error: unknown;
}

const Context = createContext<Server>({ health: undefined, states: [], taskTypes: [], admins: {}, error: undefined });

export function ServerProvider({ children }: { children: ReactNode }) {
  const loaded = useResource(
    async (signal) => {
      const [health, states, taskTypes] = await Promise.all([
        api.health(signal),
        api.states(signal),
        api.taskTypes(signal),
      ]);
      return { health, states, taskTypes };
    },
    [],
    (heard) => heard.type === 'resync',
  );
  const value = useMemo<Server>(() => {
    const taskTypes = loaded.data?.taskTypes ?? [];
    return {
      health: loaded.data?.health,
      states: loaded.data?.states ?? [],
      taskTypes,
      admins: Object.fromEntries(taskTypes.map((t) => [t.task_type, t.config_admin_id])),
      error: loaded.error,
    };
  }, [loaded.data, loaded.error]);
  return <Context value={value}>{children}</Context>;
}

export function useServer(): Server {
  return useContext(Context);
}
