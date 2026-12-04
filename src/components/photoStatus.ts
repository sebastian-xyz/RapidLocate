import type { PlacementKind } from '../workflow';

/** Colour of a photo's status dot, the same in the list, on the map and in the timeline. */
export const STATUS_DOT: Record<PlacementKind, string> = {
  high: 'bg-success',
  medium: 'bg-warning',
  low: 'bg-danger',
  existing: 'bg-txt-primary',
  manual: 'bg-manual',
  unplaced: 'bg-transparent ring-1 ring-txt-secondary',
};
