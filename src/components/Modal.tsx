import { X } from 'lucide-react';
import { useEffect, useId, useRef, type ReactNode } from 'react';

/** What can take the focus inside the dialog. */
const FOCUSABLE =
  'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

/**
 * A modal dialog: Escape, a click outside or the close button closes it. Tab and Shift+Tab
 * stay inside it, and the focus goes back where it was when it closes (WCAG 2.4.3).
 */
export function Modal(props: {
  title: string;
  closeLabel: string;
  onClose: () => void;
  /** Wider for settings, narrower for small forms. */
  size?: 'md' | 'lg';
  children: ReactNode;
}) {
  const { onClose } = props;
  const titleId = useId();
  const closeRef = useRef<HTMLButtonElement>(null);

  // Where the focus was before the dialog opened; it goes back there on close.
  useEffect(() => {
    const before = document.activeElement;
    return () => {
      if (before instanceof HTMLElement && before.isConnected) before.focus();
    };
  }, []);

  useEffect(() => {
    // A field with `autoFocus` keeps the focus; otherwise the close button gets it.
    const dialog = closeRef.current?.closest<HTMLElement>('[role="dialog"]');
    if (!dialog?.contains(document.activeElement)) closeRef.current?.focus();
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') onClose();
      if (e.key !== 'Tab' || !dialog) return;
      const focusable = [...dialog.querySelectorAll<HTMLElement>(FOCUSABLE)].filter((el) => el.offsetParent !== null);
      const first = focusable[0];
      const last = focusable.at(-1);
      if (!first || !last) return;
      const inside = dialog.contains(document.activeElement);
      if (e.shiftKey && (document.activeElement === first || !inside)) {
        e.preventDefault();
        last.focus();
      } else if (!e.shiftKey && (document.activeElement === last || !inside)) {
        e.preventDefault();
        first.focus();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [onClose]);

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-6" onClick={onClose}>
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        onClick={(e) => e.stopPropagation()}
        className={`flex max-h-full w-full flex-col overflow-hidden rounded-2xl border border-app-border bg-app-panel ${
          props.size === 'md' ? 'max-w-lg' : 'max-w-2xl'
        }`}
      >
        <div className="flex items-center justify-between border-b border-app-border px-6 py-4">
          <h2 id={titleId} className="m-0 text-lg font-bold">
            {props.title}
          </h2>
          <button
            ref={closeRef}
            type="button"
            onClick={onClose}
            className="flex items-center gap-1 rounded-lg border-0 bg-accent px-4 py-1.5 font-bold text-app-deepest"
          >
            <X aria-hidden className="size-4" />
            {props.closeLabel}
          </button>
        </div>
        {/* Focusable, so a dialog with only text can still be scrolled with the keyboard. */}
        <div tabIndex={0} className="overflow-y-auto px-6 outline-offset-[-2px]">
          {props.children}
        </div>
      </div>
    </div>
  );
}
