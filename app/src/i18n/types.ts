import type {
  KeyProviderDto,
  KeySourceDto,
  KeyWarningDto,
  PackOriginDto,
  ScanStatusDto,
  TransportModeDto,
  WorkspaceModeDto,
} from "../api/generated";

export interface I18nDictionary {
  appName: string;
  nav: {
    primaryAriaLabel: string;
    scans: string;
    packs: string;
    settings: string;
    collapseSidebar: string;
    expandSidebar: string;
  };
  shell: {
    activeScansNone: string;
    activeScansCount: (count: number) => string;
    keyUnlocked: string;
    keyLocked: string;
    keyEphemeralShort: string;
    keyUnknown: string;
    sseReconnecting: string;
    sseDisconnected: string;
    sessionExpiredTitle: string;
    sessionExpiredDescription: string;
    sessionExpiredHint: string;
    loading: string;
  };
  key: {
    sectionTitle: string;
    providerLabel: string;
    sourceLabel: string;
    statusLabel: string;
    statusUnlocked: string;
    statusLocked: string;
    sourceUnknown: string;
    ephemeralWarningTitle: string;
    ephemeralWarningBody: string;
    unlockAction: string;
    lockAction: string;
    locking: string;
    unlocking: string;
    unlockModalTitle: string;
    unlockModalDescription: string;
    passphraseLabel: string;
    passphrasePlaceholder: string;
    unlockSubmit: string;
    cancel: string;
    providers: Record<KeyProviderDto, string>;
    sources: Record<KeySourceDto, string>;
    warnings: Record<KeyWarningDto, string>;
  };
  packs: {
    title: string;
    placeholderDescription: string;
    origins: Record<PackOriginDto, string>;
    untrustedKeyPrompt: (keyIdHex: string) => string;
    trustedBadge: string;
    untrustedBadge: string;
  };
  scans: {
    title: string;
    placeholderDescription: string;
    statuses: Record<ScanStatusDto, string>;
  };
  fsBrowser: {
    title: string;
    up: string;
    showHidden: string;
    emptyDir: string;
    truncatedNotice: string;
    selectFolder: string;
    cancel: string;
    rootsLabel: string;
  };
  settings: {
    title: string;
    subtitle: string;
    saving: string;
    appearanceTitle: string;
    themeLabel: string;
    themeDark: string;
    themeLight: string;
    localeLabel: string;
    localeRu: string;
    localeEn: string;
    shellLabel: string;
    shellSidebar: string;
    shellTopbar: string;
    closeToTrayLabel: string;
    closeToTrayDescription: string;
    closeToTrayUnavailable: string;
    notificationsLabel: string;
    notificationsDescription: string;
    hideValuesOnBlurLabel: string;
    hideValuesOnBlurDescription: string;
    aboutTitle: string;
    versionLabel: string;
    dataDirLabel: string;
    workspaceModeLabel: string;
    transportLabel: string;
    trayStatusLabel: string;
    trayAvailable: string;
    trayUnavailable: string;
    workspaceModes: Record<WorkspaceModeDto, string>;
    transports: Record<TransportModeDto, string>;
  };
  errors: {
    unauthorized: string;
    forbidden: string;
    notFound: string;
    conflict: string;
    scanAlreadyActive: string;
    payloadTooLarge: string;
    wrongPassphrase: string;
    locked: string;
    packUntrustedKey: (keyIdHex?: string) => string;
    rateLimited: (retryAfterSecs: number | null) => string;
    validation: string;
    timeout: string;
    internal: string;
    network: string;
  };
}
