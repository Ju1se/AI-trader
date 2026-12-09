// One polite live region for the whole page (Modern Web Guidance, accessibility): results of
// actions and errors that appear while a person works are read out once, a moment later, so
// they do not talk over what the screen reader is saying.

let region: HTMLElement | null = null;
let timer: number | undefined;

export function attachAnnouncer(element: HTMLElement | null): void {
  region = element;
}

export function announce(text: string): void {
  if (!region) return;
  window.clearTimeout(timer);
  region.textContent = '';
  const target = region;
  timer = window.setTimeout(() => {
    target.textContent = text;
  }, 250);
}
