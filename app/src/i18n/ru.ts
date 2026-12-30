import type { I18nDictionary } from "./types";

export const ru: I18nDictionary = {
  appName: "Angry Data Scanner",
  nav: {
    primaryAriaLabel: "Основная навигация",
    scans: "Сканы",
    packs: "Пакеты",
    settings: "Настройки",
    collapseSidebar: "Свернуть панель",
    expandSidebar: "Развернуть панель",
  },
  shell: {
    activeScansNone: "Нет активных сканов",
    activeScansCount: (count) =>
      count === 1 ? "Активный скан: 1" : `Активных сканов: ${count}`,
    keyUnlocked: "Ключ разблокирован",
    keyLocked: "Ключ заблокирован",
    keyEphemeralShort: "Временный ключ",
    keyUnknown: "Статус ключа: —",
    sseReconnecting:
      "Потеряна связь с локальным сервисом. Выполняется переподключение…",
    sseDisconnected: "Соединение с локальным сервисом прервано.",
    sessionExpiredTitle: "Сессия устарела — откройте UI из трея",
    sessionExpiredDescription:
      "Текущая веб-сессия больше не действительна или локальный сервер был перезапущен.",
    sessionExpiredHint:
      "Нажмите «Открыть интерфейс» в системном трее или перезапустите приложение.",
    loading: "Загрузка…",
  },
  key: {
    sectionTitle: "Ключ",
    providerLabel: "Провайдер ключа",
    sourceLabel: "Источник ключа",
    statusLabel: "Состояние",
    statusUnlocked: "Разблокирован",
    statusLocked: "Заблокирован",
    sourceUnknown: "Не загружен",
    ephemeralWarningTitle: "Используется временный сеансовый ключ",
    ephemeralWarningBody:
      "Ключ хранится только в памяти текущей сессии. После перезапуска расшифровка сохранённых значений этого запуска станет недоступна.",
    unlockAction: "Разблокировать",
    lockAction: "Заблокировать",
    locking: "Блокировка…",
    unlocking: "Проверка…",
    unlockModalTitle: "Разблокировка ключа",
    unlockModalDescription:
      "Введите парольную фразу рабочей области для доступа к защищённым операциям.",
    passphraseLabel: "Парольная фраза",
    passphrasePlaceholder: "Введите парольную фразу",
    unlockSubmit: "Разблокировать",
    cancel: "Отмена",
    providers: {
      auto: "Автоматический",
      passphrase: "Парольная фраза",
      key_file: "Файл ключа",
    },
    sources: {
      os_keystore: "Системное хранилище ключей",
      local_file: "Локальный файл ключа",
      explicit_passphrase: "Парольная фраза",
      explicit_key_file: "Указанный файл ключа",
      ephemeral: "Временный ключ сеанса",
    },
    warnings: {
      ephemeral_session_key:
        "Используется временный сеансовый ключ: после перезапуска сохранённые значения нельзя будет расшифровать.",
    },
  },
  packs: {
    title: "Пакеты детекторов",
    placeholderDescription:
      "Управление пакетами .adspack будет доступно в этом разделе.",
    origins: {
      workspace: "Рабочая область",
      binary_adjacent: "Рядом с приложением",
      env_var: "Переменная окружения",
      explicit: "Указан вручную",
    },
    untrustedKeyPrompt: (keyIdHex) =>
      `Подпись пакета выполнена недоверенным ключом (${keyIdHex}). Подтвердите доверие, чтобы продолжить импорт.`,
    trustedBadge: "Доверенный",
    untrustedBadge: "Недоверенный",
  },
  scans: {
    title: "Сканирования",
    placeholderDescription:
      "Запуск, мониторинг и история сканирований будут доступны в этом разделе.",
    statuses: {
      running: "Выполняется",
      paused: "На паузе",
      completed: "Завершён",
      cancelled: "Отменён",
      failed: "Ошибка",
      interrupted: "Прерван",
    },
  },
  fsBrowser: {
    title: "Выбор каталога",
    up: "Наверх",
    showHidden: "Скрытые файлы",
    emptyDir: "Каталог пуст",
    truncatedNotice: "Показана только часть элементов каталога.",
    selectFolder: "Выбрать текущий каталог",
    cancel: "Отмена",
    rootsLabel: "Корни",
  },
  settings: {
    title: "Настройки",
    subtitle: "Параметры интерфейса, ключа рабочей области и сведения о среде.",
    saving: "Сохранение…",
    appearanceTitle: "Оформление",
    themeLabel: "Тема",
    themeDark: "Тёмная",
    themeLight: "Светлая",
    localeLabel: "Язык интерфейса",
    localeRu: "Русский",
    localeEn: "English",
    shellLabel: "Оболочка навигации",
    shellSidebar: "Сайдбар",
    shellTopbar: "Верхняя капсула",
    closeToTrayLabel: "Сворачивать в трей при закрытии",
    closeToTrayDescription:
      "При закрытии окна приложение продолжит работу в фоновом режиме.",
    closeToTrayUnavailable:
      "Системный трей недоступен в текущей сессии — параметр отключён.",
    notificationsLabel: "Системные уведомления",
    notificationsDescription:
      "Показывать сводку ОС после завершения сканирования.",
    hideValuesOnBlurLabel: "Скрывать значения при потере фокуса",
    hideValuesOnBlurDescription:
      "Автоматически маскировать раскрытые данные при переключении окна.",
    aboutTitle: "О программе",
    versionLabel: "Версия",
    dataDirLabel: "Каталог данных",
    workspaceModeLabel: "Режим рабочей области",
    transportLabel: "Режим транспорта",
    trayStatusLabel: "Системный трей",
    trayAvailable: "Доступен",
    trayUnavailable: "Недоступен",
    workspaceModes: {
      installed: "Установленный",
      portable: "Портативный",
    },
    transports: {
      tauri: "Tauri",
      web: "Локальный веб (--app)",
    },
  },
  errors: {
    unauthorized: "Сессия устарела — откройте UI из трея.",
    forbidden: "Недостаточно прав для выполнения операции.",
    notFound: "Запрошенный ресурс не найден.",
    conflict: "Операция конфликтует с текущим состоянием.",
    scanAlreadyActive: "Скан уже выполняется и не может быть изменён или удалён.",
    payloadTooLarge: "Размер передаваемых данных превышает допустимый лимит.",
    wrongPassphrase: "Неверная парольная фраза. Проверьте ввод и повторите попытку.",
    locked: "Ключ рабочей области заблокирован. Разблокируйте его для продолжения.",
    packUntrustedKey: (keyIdHex) =>
      keyIdHex
        ? `Ключ подписи пакета (${keyIdHex}) не входит в список доверенных.`
        : "Ключ подписи пакета не входит в список доверенных.",
    rateLimited: (retryAfterSecs) =>
      retryAfterSecs !== null
        ? `Слишком много попыток. Повторите через ${retryAfterSecs} с.`
        : "Слишком много попыток. Подождите немного и повторите.",
    validation: "Проверьте корректность введённых данных.",
    timeout: "Превышено время ожидания ответа сервиса.",
    internal: "Внутренняя ошибка локального сервиса.",
    network: "Не удалось связаться с локальным сервисом.",
  },
};
