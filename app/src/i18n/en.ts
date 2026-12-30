import type { I18nDictionary } from "./types";

export const en: I18nDictionary = {
  appName: "Angry Data Scanner",
  nav: {
    primaryAriaLabel: "Primary navigation",
    scans: "Scans",
    packs: "Packs",
    settings: "Settings",
    collapseSidebar: "Collapse sidebar",
    expandSidebar: "Expand sidebar",
  },
  shell: {
    activeScansNone: "No active scans",
    activeScansCount: (count) =>
      count === 1 ? "1 active scan" : `${count} active scans`,
    keyUnlocked: "Key unlocked",
    keyLocked: "Key locked",
    keyEphemeralShort: "Ephemeral key",
    keyUnknown: "Key status: —",
    sseReconnecting:
      "Connection to the local service was lost. Reconnecting…",
    sseDisconnected: "Disconnected from the local service.",
    sessionExpiredTitle: "Session expired — open UI from the system tray",
    sessionExpiredDescription:
      "This web session is no longer valid or the local host has restarted.",
    sessionExpiredHint:
      "Use “Open UI” in the system tray icon or relaunch the application.",
    loading: "Loading…",
  },
  key: {
    sectionTitle: "Key",
    providerLabel: "Key provider",
    sourceLabel: "Key source",
    statusLabel: "Status",
    statusUnlocked: "Unlocked",
    statusLocked: "Locked",
    sourceUnknown: "Not loaded",
    ephemeralWarningTitle: "Ephemeral session key is active",
    ephemeralWarningBody:
      "The key exists only in memory for this session. After restart, stored values from this run will no longer be decryptable.",
    unlockAction: "Unlock",
    lockAction: "Lock",
    locking: "Locking…",
    unlocking: "Verifying…",
    unlockModalTitle: "Unlock workspace key",
    unlockModalDescription:
      "Enter the workspace passphrase to unlock protected operations.",
    passphraseLabel: "Passphrase",
    passphrasePlaceholder: "Enter passphrase",
    unlockSubmit: "Unlock",
    cancel: "Cancel",
    providers: {
      auto: "Automatic",
      passphrase: "Passphrase",
      key_file: "Key file",
    },
    sources: {
      os_keystore: "OS keystore",
      local_file: "Local key file",
      explicit_passphrase: "Passphrase",
      explicit_key_file: "Explicit key file",
      ephemeral: "Ephemeral session key",
    },
    warnings: {
      ephemeral_session_key:
        "Ephemeral session key is active: stored values cannot be decrypted after restart.",
    },
  },
  packs: {
    title: "Detector packs",
    placeholderDescription:
      "Management of .adspack detector packages will be available here.",
    origins: {
      workspace: "Workspace",
      binary_adjacent: "Bundled next to binary",
      env_var: "Environment variable",
      explicit: "Explicit path",
    },
    untrustedKeyPrompt: (keyIdHex) =>
      `This pack is signed by an untrusted key (${keyIdHex}). Confirm trust to import it.`,
    trustedBadge: "Trusted",
    untrustedBadge: "Untrusted",
  },
  scans: {
    title: "Scans",
    placeholderDescription:
      "Starting, monitoring, and reviewing scan history will be available here.",
    statuses: {
      running: "Running",
      paused: "Paused",
      completed: "Completed",
      cancelled: "Cancelled",
      failed: "Failed",
      interrupted: "Interrupted",
    },
  },
  fsBrowser: {
    title: "Choose folder",
    up: "Up",
    showHidden: "Show hidden",
    emptyDir: "Directory is empty",
    truncatedNotice: "Only a subset of entries is displayed.",
    selectFolder: "Select current folder",
    cancel: "Cancel",
    rootsLabel: "Roots",
  },
  settings: {
    title: "Settings",
    subtitle: "Appearance preferences, workspace key status, and environment details.",
    saving: "Saving…",
    appearanceTitle: "Appearance",
    themeLabel: "Theme",
    themeDark: "Dark",
    themeLight: "Light",
    localeLabel: "Language",
    localeRu: "Русский",
    localeEn: "English",
    shellLabel: "Navigation shell",
    shellSidebar: "Sidebar",
    shellTopbar: "Top capsule",
    closeToTrayLabel: "Minimize to tray on close",
    closeToTrayDescription:
      "Keep running in the background when the main window is closed.",
    closeToTrayUnavailable:
      "System tray is unavailable in this session — option disabled.",
    notificationsLabel: "OS notifications",
    notificationsDescription:
      "Show a summary notification when a scan finishes.",
    hideValuesOnBlurLabel: "Hide values on window blur",
    hideValuesOnBlurDescription:
      "Automatically mask revealed values when the window loses focus.",
    aboutTitle: "About",
    versionLabel: "Version",
    dataDirLabel: "Data directory",
    workspaceModeLabel: "Workspace mode",
    transportLabel: "Transport mode",
    trayStatusLabel: "System tray",
    trayAvailable: "Available",
    trayUnavailable: "Unavailable",
    workspaceModes: {
      installed: "Installed",
      portable: "Portable",
    },
    transports: {
      tauri: "Tauri",
      web: "Local web (--app)",
    },
  },
  errors: {
    unauthorized: "Session expired — open UI from the system tray.",
    forbidden: "Permission denied for this operation.",
    notFound: "Requested resource was not found.",
    conflict: "Operation conflicts with the current state.",
    scanAlreadyActive: "Scan is currently active and cannot be modified or deleted.",
    payloadTooLarge: "Uploaded payload exceeds the maximum allowed size.",
    wrongPassphrase: "Incorrect passphrase. Please try again.",
    locked: "Workspace key is locked. Unlock it to continue.",
    packUntrustedKey: (keyIdHex) =>
      keyIdHex
        ? `Pack signing key (${keyIdHex}) is not trusted.`
        : "Pack signing key is not trusted.",
    rateLimited: (retryAfterSecs) =>
      retryAfterSecs !== null
        ? `Too many attempts. Retry in ${retryAfterSecs}s.`
        : "Too many attempts. Please wait and try again.",
    validation: "Please check the entered values.",
    timeout: "The local service timed out.",
    internal: "Internal local service error.",
    network: "Unable to reach the local service.",
  },
};
