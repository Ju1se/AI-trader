import { useEffect, useRef, useSyncExternalStore } from 'react';
import type { Change } from '../api/types.ts';

// One connection to the API's event stream (GET /v1/stream) for the whole page. It only says
// which task changed; pages fetch what they show again. The browser reconnects by itself;
// after a reconnect every listener hears a `resync`, since changes may have been missed.

export type Heard = Change | { type: 'resync' };
type Listener = (heard: Heard) => void;

const listeners = new Set<Listener>();
let source: EventSource | null = null;
let live = false;
let dropped = false;
const liveListeners = new Set<() => void>();

function setLive(value: boolean) {
  if (live === value) return;
  live = value;
  for (const listener of liveListeners) listener();
}

function tell(heard: Heard) {
  for (const listener of listeners) listener(heard);
}

function connect() {
  source = new EventSource('/v1/stream');
  source.addEventListener('open', () => {
    setLive(true);
    if (dropped) tell({ type: 'resync' });
    dropped = false;
  });
  source.addEventListener('error', () => {
    setLive(false);
    dropped = true;
  });
  for (const type of ['task.created', 'task.updated'] as const) {
    source.addEventListener(type, (event) => {
      try {
        tell(JSON.parse((event as MessageEvent<string>).data) as Change);
      } catch {
        tell({ type: 'resync' });
      }
    });
  }
}

/** Hear every change until the returned function is called. */
export function listen(listener: Listener): () => void {
  listeners.add(listener);
  if (!source) connect();
  return () => {
    listeners.delete(listener);
  };
}

/** Call `onHeard` for each change while the component is shown. */
export function useChanges(onHeard: Listener): void {
  const latest = useRef(onHeard);
  latest.current = onHeard;
  useEffect(() => listen((heard) => latest.current(heard)), []);
}

/** Whether the event stream is connected. */
export function useLive(): boolean {
  return useSyncExternalStore(
    (listener) => {
      liveListeners.add(listener);
      if (!source) connect();
      return () => liveListeners.delete(listener);
    },
    () => live,
  );
}
