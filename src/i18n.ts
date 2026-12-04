import i18next from 'i18next';
import LanguageDetector from 'i18next-browser-languagedetector';
import { initReactI18next } from 'react-i18next';

import de from '../locales/de/common.json';
import en from '../locales/en/common.json';

export const SUPPORTED_LANGUAGES = ['en', 'de'] as const;
export type Language = (typeof SUPPORTED_LANGUAGES)[number];

// The language chosen in the settings wins (applied in App); otherwise the system language.
// English is the source language and the fallback.
void i18next
  .use(LanguageDetector)
  .use(initReactI18next)
  .init({
    resources: { en: { common: en }, de: { common: de } },
    supportedLngs: SUPPORTED_LANGUAGES,
    nonExplicitSupportedLngs: true, // de-AT, de-CH → de
    fallbackLng: 'en',
    defaultNS: 'common',
    detection: { order: ['navigator'], caches: [] },
    interpolation: { escapeValue: false }, // React escapes already
  });

export default i18next;
