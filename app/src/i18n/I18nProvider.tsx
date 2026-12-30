import { useMemo, type ReactNode } from "react";
import type { LocaleDto } from "../api/generated";
import { getDictionary, I18nContext } from "./index";

export interface I18nProviderProps {
  locale: LocaleDto;
  children: ReactNode;
}

export function I18nProvider({ locale, children }: I18nProviderProps) {
  const value = useMemo(
    () => ({
      locale,
      t: getDictionary(locale),
    }),
    [locale],
  );

  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>;
}
