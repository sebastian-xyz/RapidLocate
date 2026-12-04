import { ImageOff } from 'lucide-react';
import { useTranslation } from 'react-i18next';

import type { Photo } from '../bindings/Photo';

/** Extensions of HEIF files (rapidlocate_core::heic::HEIF_EXTENSIONS). */
const HEIF = /\.(heic|heif|hif)$/i;

/**
 * Stands in for a preview that could not be made. For HEIC it says what the system lacks
 * (libheif on Linux, Microsoft's HEIF extension on Windows).
 */
export function NoPreview({ photo, className }: { photo?: Pick<Photo, 'id'>; className: string }) {
  const { t } = useTranslation();
  const label = t(photo && HEIF.test(photo.id) ? 'match.noHeicPreview' : 'match.noPreview');
  return (
    <ImageOff role="img" aria-label={label} className={className}>
      <title>{label}</title>
    </ImageOff>
  );
}
