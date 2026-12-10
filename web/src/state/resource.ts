import { type DependencyList, useCallback, useEffect, useRef, useState } from 'react';

/** Changes heard within this long of each other load the data once. */
const SETTLE_MS = 150;
import { type Heard, useChanges } from './changes.ts';

export interface Resource<T> {
  data: T | undefined;
  error: unknown;
  /** True while a load is in flight; earlier data stays shown meanwhile. */
  loading: boolean;
  reload: () => void;
}

/**
 * Data from the API, loaded again when `deps` change, when `reload` is called, and when
 * the event stream announces a change `when` accepts. A load still in flight when the next
 * one starts is cancelled, so an older answer never replaces a newer one.
 */
export function useResource<T>(
  load: (signal: AbortSignal) => Promise<T>,
  deps: DependencyList,
  when?: (heard: Heard) => boolean,
): Resource<T> {
  const [data, setData] = useState<T>();
  const [error, setError] = useState<unknown>();
  const [loading, setLoading] = useState(true);
  const [round, setRound] = useState(0);
  const reload = useCallback(() => setRound((n) => n + 1), []);
  const loader = useRef(load);
  loader.current = load;

  useEffect(() => {
    const controller = new AbortController();
    setLoading(true);
    loader.current(controller.signal).then(
      (value) => {
        if (controller.signal.aborted) return;
        setData(value);
        setError(undefined);
        setLoading(false);
      },
      (reason: unknown) => {
        if (controller.signal.aborted) return;
        setError(reason);
        setLoading(false);
      },
    );
    return () => controller.abort();
    // The caller names in `deps` what makes it load anew.
  }, [...deps, round]);

  // A task moving on announces several changes in a burst: load once after they settle
  // (Modern Web Guidance, performance: debounce rapid events).
  const settle = useRef<number | undefined>(undefined);
  useEffect(() => () => window.clearTimeout(settle.current), []);
  useChanges((heard) => {
    if (!when || !(heard.type === 'resync' || when(heard))) return;
    window.clearTimeout(settle.current);
    settle.current = window.setTimeout(reload, SETTLE_MS);
  });

  return { data, error, loading, reload };
}
