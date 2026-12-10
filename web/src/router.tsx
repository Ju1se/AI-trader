import { type AnchorHTMLAttributes, type MouseEvent, useEffect, useSyncExternalStore } from 'react';
import { flushSync } from 'react-dom';
import { type Route, parse } from './routes.ts';

// Moving between pages without reloading: the History API, a same-document view transition
// where the browser has one (Modern Web Guidance, same-document-transitions), and focus on
// the new page's heading afterwards, so keyboard and screen reader users land on it.

const listeners = new Set<() => void>();

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  window.addEventListener('popstate', listener);
  return () => {
    listeners.delete(listener);
    window.removeEventListener('popstate', listener);
  };
}

let snapshot: { key: string; route: Route } | undefined;

function current(): Route {
  const key = location.pathname + location.search;
  if (snapshot?.key !== key) snapshot = { key, route: parse(location.pathname, location.search) };
  return snapshot.route;
}

export function useRoute(): Route {
  return useSyncExternalStore(subscribe, current);
}

/** The id of every page's main heading: focused after a page change. */
export const PAGE_HEADING = 'page-heading';

// Whether the page navigated to still owes its heading the focus. The new page takes it
// when it mounts (see useTitle), not the navigation: right after a navigation the heading
// in the page can still be the old page's, and a page loaded on first use comes later.
let headingWanted = false;

const APP = 'AI 投研工作台';

/** The document's title for the page shown: each view of the app is a page (WCAG 2.4.2). */
export function useTitle(title: string | undefined): void {
  useEffect(() => {
    document.title = title ? `${title} · ${APP}` : APP;
  }, [title]);
  // Every page names itself once it is shown: the moment its heading exists. The page has
  // just been scrolled to its top, where the heading is, so the focus may scroll.
  useEffect(() => {
    if (!headingWanted) return;
    headingWanted = false;
    document.getElementById(PAGE_HEADING)?.focus();
  }, []);
}

export function navigate(to: string, { replace = false } = {}): void {
  if (to === location.pathname + location.search) return;
  headingWanted = true;
  const update = () => {
    if (replace) history.replaceState(null, '', to);
    else history.pushState(null, '', to);
    for (const listener of listeners) listener();
    window.scrollTo({ top: 0 });
  };
  const still = matchMedia('(prefers-reduced-motion: reduce)').matches;
  if (!document.startViewTransition || still || document.hidden) {
    flushSync(update);
    return;
  }
  const transition = document.startViewTransition(() => flushSync(update));
  // A skipped transition (another one began, or the page was hidden) rejects `ready`; the
  // update itself has run all the same, so that is no error.
  transition.ready.catch(() => {});
}

type LinkProps = AnchorHTMLAttributes<HTMLAnchorElement> & { to: string };

/** A link to a page of the workbench; it opens in a new tab as any link does. */
export function Link({ to, onClick, ...rest }: LinkProps) {
  const follow = (event: MouseEvent<HTMLAnchorElement>) => {
    onClick?.(event);
    const plain =
      event.button === 0 &&
      !event.defaultPrevented &&
      !(event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) &&
      !rest.target;
    if (!plain) return;
    event.preventDefault();
    navigate(to);
  };
  return <a href={to} onClick={follow} {...rest} />;
}
