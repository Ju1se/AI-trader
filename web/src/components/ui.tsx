import { Fragment, type ReactNode, type RefObject, useEffect, useId, useRef } from 'react';
import type { StateCode } from '../api/types.ts';
import { fromNow, localTime } from '../format.ts';
import { explain } from '../labels.ts';
import { announce } from './announcer.ts';

/** An activity indicator: the native indeterminate <progress>, styled as a ring. */
export function Spinner({ label }: { label: string }) {
  return <progress className="spinner" aria-label={label} />;
}

/** A task's state as a badge: its words, never its colour alone. */
export function StateBadge({ state, label }: { state: StateCode; label: string }) {
  return <span className={`badge state-${state.toLowerCase().replaceAll('_', '-')}`}>{label}</span>;
}

export function ErrorNote({ error }: { error: unknown }) {
  if (!error) return null;
  return (
    <p className="note bad" role="alert">
      <span aria-hidden="true">⚠ </span>
      {explain(error)}
    </p>
  );
}

/** A time as how far off it is, and when that is in the reader's time zone. */
export function When({ iso }: { iso: string }) {
  return (
    <time dateTime={iso}>
      {fromNow(iso)}
      <span className="muted">({localTime(iso)})</span>
    </time>
  );
}

/** Terms and their values. */
export function Facts({ items }: { items: [string, ReactNode][] }) {
  return (
    <dl className="facts">
      {items.map(([term, value]) => (
        <div key={term}>
          <dt>{term}</dt>
          <dd>{value}</dd>
        </div>
      ))}
    </dl>
  );
}

/**
 * A table in a named, keyboard-scrollable region that stacks into cards when its container
 * is narrow (Modern Web Guidance, responsive-table). Cells carry `data-label` for the
 * stacked layout.
 */
export function TableRegion({ caption, children }: { caption: ReactNode; children: ReactNode }) {
  const id = useId();
  return (
    <div className="table-region" role="region" aria-labelledby={id} tabIndex={0}>
      <table>
        <caption id={id}>{caption}</caption>
        {children}
      </table>
    </div>
  );
}

/**
 * A modal dialog: the native <dialog> opened with showModal(), so the browser gives it focus
 * containment, an inert page, Esc and the back gesture, and returns focus to whatever opened
 * it (Modern Web Guidance, dialog). Its title is the level-1 heading of the dialog.
 *
 * `round` opens it: each new number opens it again with fresh content, and 0 closes it. The
 * browser closes it by itself too (Esc, a `formmethod="dialog"` button); that needs no word
 * back, so opening never waits on the close event, which the browser sends later.
 */
export function Modal({ round, title, children }: { round: number; title: string; children: ReactNode }) {
  const ref = useRef<HTMLDialogElement>(null);
  const titleId = useId();
  useEffect(() => {
    const dialog = ref.current;
    if (!dialog) return;
    if (round > 0) {
      if (!dialog.open) dialog.showModal();
      // React does not write `autofocus` into the page, so the dialog's own focusing steps
      // cannot see it: the control marked `data-autofocus` is focused here instead.
      dialog.querySelector<HTMLElement>('[data-autofocus]')?.focus();
    } else if (dialog.open) {
      dialog.close();
    }
  }, [round]);
  return (
    <dialog ref={ref} className="modal" aria-labelledby={titleId}>
      <h1 id={titleId}>{title}</h1>
      {round > 0 && <Fragment key={round}>{children}</Fragment>}
    </dialog>
  );
}

export interface FieldProps {
  id: string;
  'data-error': string;
  'aria-describedby'?: string;
  'aria-invalid': 'false';
  required: boolean;
}

/**
 * A labelled form control with an optional hint and the message shown once the control is
 * `:user-invalid`, that is after the person has interacted with it. A required field says so
 * in its label as well as with `required` (Modern Web Guidance, forms).
 */
export function Field({
  label,
  hint,
  error,
  required = false,
  children,
}: {
  label: string;
  hint?: ReactNode;
  error: string;
  required?: boolean;
  children: (props: FieldProps) => ReactNode;
}) {
  const id = useId();
  const hintId = `${id}-hint`;
  const errorId = `${id}-error`;
  return (
    <div className="field">
      <label htmlFor={id}>
        {label}
        {required && <span className="required">(必填)</span>}
      </label>
      {hint && (
        <p id={hintId} className="hint">
          {hint}
        </p>
      )}
      {children({
        id,
        'data-error': errorId,
        'aria-describedby': hint ? hintId : undefined,
        'aria-invalid': 'false',
        required,
      })}
      <p id={errorId} className="field-error">
        <span aria-hidden="true">⚠ </span>
        {error}
      </p>
    </div>
  );
}

type Control = HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement;

function isControl(target: EventTarget | null): target is Control {
  return (
    target instanceof HTMLInputElement ||
    target instanceof HTMLTextAreaElement ||
    target instanceof HTMLSelectElement
  );
}

/**
 * Keep `aria-invalid` and `aria-describedby` of a form's fields in step with `:user-invalid`,
 * which the browser sets only after the person interacted with a field, and read out an
 * error that appears when they leave a field (Modern Web Guidance, accessible-error-
 * announcement). Each field names its message's id in `data-error`.
 */
export function useFieldChecks(form: RefObject<HTMLFormElement | null>): void {
  useEffect(() => {
    const element = form.current;
    if (!element) return;
    // The browser's own message for an invalid field is in its language, not the page's:
    // give it the field's message instead (ValidityState and setCustomValidity).
    const explain = (control: Control) => {
      control.setCustomValidity('');
      if (control.validity.valid) return;
      const errorId = control.dataset.error;
      const message = errorId && document.getElementById(errorId)?.textContent?.replace('⚠', '').trim();
      if (message) control.setCustomValidity(message);
    };
    for (const control of element.elements) {
      if (isControl(control)) explain(control);
    }
    const sync = (control: Control, speak: boolean) => {
      const shown = control.matches(':user-invalid');
      const was = control.getAttribute('aria-invalid') === 'true';
      control.setAttribute('aria-invalid', shown ? 'true' : 'false');
      const errorId = control.dataset.error;
      if (!errorId) return;
      const ids = (control.getAttribute('aria-describedby') ?? '')
        .split(/\s+/)
        .filter((id) => id && id !== errorId);
      if (shown) ids.push(errorId);
      if (ids.length) control.setAttribute('aria-describedby', ids.join(' '));
      else control.removeAttribute('aria-describedby');
      if (speak && shown && !was) {
        const label = control.labels?.[0]?.textContent ?? '';
        const message = document.getElementById(errorId)?.textContent?.replace('⚠', '').trim();
        if (message) announce(`${label}:${message}`);
      }
    };
    const onLeave = (event: Event) => {
      if (!isControl(event.target)) return;
      explain(event.target);
      sync(event.target, true);
    };
    const onEdit = (event: Event) => {
      if (!isControl(event.target)) return;
      explain(event.target);
      sync(event.target, false);
    };
    // After a failed submit the browser marks the fields and moves focus to the first one,
    // which then reads its own message: no announcement on top.
    const onInvalid = (event: Event) => {
      if (!isControl(event.target)) return;
      explain(event.target);
      const control = event.target;
      queueMicrotask(() => sync(control, false));
    };
    element.addEventListener('blur', onLeave, true);
    element.addEventListener('change', onLeave);
    element.addEventListener('input', onEdit);
    element.addEventListener('invalid', onInvalid, true);
    return () => {
      element.removeEventListener('blur', onLeave, true);
      element.removeEventListener('change', onLeave);
      element.removeEventListener('input', onEdit);
      element.removeEventListener('invalid', onInvalid, true);
    };
  }, [form]);
}

/** A short line saying what just happened, read out to screen reader users too. */
export function useAnnounce(text: string | undefined): void {
  useEffect(() => {
    if (text) announce(text);
  }, [text]);
}

/** Whether a timestamp has passed, for deadlines. */
export function isPast(iso: string): boolean {
  return Date.parse(iso) < Date.now();
}
