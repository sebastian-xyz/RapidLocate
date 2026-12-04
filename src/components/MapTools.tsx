import { Combine, Eraser, Lasso, MapPin, Redo2, Search, Undo2, X } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import { useShallow } from 'zustand/react/shallow';

import { useWorkflowStore } from '../stores/workflowStore';
import { isMac, shortcut } from '../workflow';
import { PlaceSearch } from './PlaceSearch';

function ToolButton(props: { label: string; active?: boolean; onClick: () => void; children: ReactNode }) {
  return (
    <button
      type="button"
      onClick={props.onClick}
      aria-pressed={props.active}
      title={props.label}
      className={`flex items-center gap-1.5 rounded-md border-0 px-2.5 py-1.5 text-xs font-bold ${
        props.active ? 'bg-accent text-app-deepest' : 'bg-app-card text-txt-primary hover:bg-app-border'
      }`}
    >
      {props.children}
      {props.label}
    </button>
  );
}

/** Search, lasso, and what to do with the selection: place by click, merge, remove. */
export function MapTools() {
  const { t } = useTranslation();
  const { selection, tool, setTool, select, mergeSelection, clearSelection } = useWorkflowStore(
    useShallow((s) => ({
      selection: s.selection,
      tool: s.tool,
      setTool: s.setTool,
      select: s.select,
      mergeSelection: s.mergeSelection,
      clearSelection: s.clearSelection,
    })),
  );
  const { canUndo, canRedo, undo, redo } = useWorkflowStore(
    useShallow((s) => ({ canUndo: s.canUndo, canRedo: s.canRedo, undo: s.undo, redo: s.redo })),
  );
  const mac = isMac();
  const [message, setMessage] = useState<string | null>(null);
  const count = selection.length;

  return (
    <div className="absolute top-3 left-3 z-20 flex max-w-[calc(100%-5rem)] flex-col gap-2">
      <div className="flex flex-wrap items-center gap-1.5 rounded-xl border border-app-border bg-app-panel/95 p-1.5 shadow-lg">
        <IconButton
          label={t('tools.undo', { keys: shortcut('Z', mac) })}
          disabled={!canUndo}
          onClick={() => void undo()}
        >
          <Undo2 aria-hidden className="size-4" />
        </IconButton>
        <IconButton
          label={t('tools.redo', { keys: shortcut('Z', mac, true) })}
          disabled={!canRedo}
          onClick={() => void redo()}
        >
          <Redo2 aria-hidden className="size-4" />
        </IconButton>
        <span aria-hidden className="mx-0.5 h-5 w-px bg-app-border" />
        <ToolButton
          label={t('tools.search')}
          active={tool === 'search'}
          onClick={() => setTool(tool === 'search' ? 'none' : 'search')}
        >
          <Search aria-hidden className="size-4" />
        </ToolButton>
        <ToolButton
          label={t('tools.lasso')}
          active={tool === 'lasso'}
          onClick={() => setTool(tool === 'lasso' ? 'none' : 'lasso')}
        >
          <Lasso aria-hidden className="size-4" />
        </ToolButton>
        {count > 0 && (
          <>
            <span className="px-1.5 text-xs text-txt-secondary">{t('tools.selected', { count })}</span>
            <ToolButton
              label={t('tools.place')}
              active={tool === 'place'}
              onClick={() => setTool(tool === 'place' ? 'none' : 'place')}
            >
              <MapPin aria-hidden className="size-4" />
            </ToolButton>
            {count > 1 && (
              <ToolButton
                label={t('tools.merge')}
                onClick={() => void mergeSelection().then((ok) => setMessage(ok ? null : t('tools.mergeNothing')))}
              >
                <Combine aria-hidden className="size-4" />
              </ToolButton>
            )}
            <ToolButton label={t('tools.clear')} onClick={() => void clearSelection()}>
              <Eraser aria-hidden className="size-4" />
            </ToolButton>
            <button
              type="button"
              onClick={() => select(null)}
              aria-label={t('tools.deselect')}
              title={t('tools.deselect')}
              className="flex size-7 items-center justify-center rounded-md border-0 bg-transparent text-txt-secondary hover:text-txt-primary"
            >
              <X aria-hidden className="size-4" />
            </button>
          </>
        )}
      </div>
      {tool === 'place' && <Hint>{t('tools.placeHint', { count })}</Hint>}
      {tool === 'lasso' && <Hint>{t('tools.lassoHint')}</Hint>}
      {tool === 'search' && <PlaceSearch />}
      {message && <Hint>{message}</Hint>}
    </div>
  );
}

function IconButton(props: { label: string; disabled: boolean; onClick: () => void; children: ReactNode }) {
  return (
    <button
      type="button"
      onClick={props.onClick}
      disabled={props.disabled}
      aria-label={props.label}
      title={props.label}
      className="flex size-7 items-center justify-center rounded-md border-0 bg-app-card text-txt-primary hover:bg-app-border disabled:cursor-default disabled:bg-transparent disabled:text-txt-secondary/50"
    >
      {props.children}
    </button>
  );
}

function Hint({ children }: { children: ReactNode }) {
  return (
    <p
      role="status"
      className="m-0 self-start rounded-lg bg-app-panel/95 px-3 py-1.5 text-xs text-txt-secondary shadow"
    >
      {children}
    </p>
  );
}
