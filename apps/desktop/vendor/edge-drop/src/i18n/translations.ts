export interface TranslationKeys {
  filters: {
    all: string
    text: string
    links: string
    images: string
    files: string
    colors?: string
    title?: string
  }
  tabs: {
    behaviour: string
    position: string
    appearance: string
    updates?: string
    generalStartup?: string
    activationShortcuts?: string
    clipboardRules?: string
    storageRetention?: string
  }
  header: {
    searchPlaceholder: string
    settings: string
    close: string
    whatsNew: string
  }
  behaviour: {
    languageTitle: string
    languageDesc: string
    systemDefault: string
    launchAtLoginTitle: string
    launchAtLoginDesc: string
    incognitoTitle: string
    incognitoDesc: string
    hoverActivationTitle: string
    hoverActivationDescOn: string
    hoverActivationDescOff: string
    toggleHotkeyTitle?: string
    toggleHotkeyDesc?: string
    hotkeyEdit?: string
    hotkeyRecording?: string
    hotkeyCancel?: string
    hotkeyReset?: string
    disabledHoverOff: string
    fullscreenProtectionTitle: string
    fullscreenProtectionDesc: string
    clearUnpinnedTitle: string
    clearUnpinnedDesc: string
    movePastedToTopTitle: string
    movePastedToTopDesc: string
    soundEffectsTitle: string
    soundEffectsDesc: string
    autoUpdatesTitle: string
    autoUpdatesDescOn: string
    autoUpdatesDescOff: string
    updateModeAuto?: string
    updateModeNotify?: string
    updateModeOff?: string
    updateModeNotifyDesc?: string
    updateLabelReady?: string
    updateLabelDownloading?: string
    updateLabelAvailable?: string
    checkForUpdates: string
    checkingForUpdates: string
    isUpToDate: string
    checkAgain: string
    tryAgain: string
    updateCheckFailed: string
    updateAvailableTitle: string
    updateAvailableDesc: string
    downloadAndUpdate: string
    update?: string
    restart?: string
    restarting?: string
    skip: string
    downloadingUpdate: string
    downloadingWithPercent?: string
    updateReadyTitle: string
    updateReadyDesc: string
    restartToUpdate: string
    restartToUpdateBelow: string
    newUpdateAvailableBelow: string
    restartFailed?: string
    autoDeleteTitle: string
    autoDeleteDesc: string
    never: string
    capacityTitle: string
    capacityDesc: string
  }
  position: {
    edgePlacementTitle: string
    edgePlacementDesc: string
    leftEdge: string
    rightEdge: string
    topEdge?: string
    bottomEdge?: string
    horizontalPositionTitle?: string
    horizontalPositionDesc?: string
    displayTitle: string
    displayDesc: string
    primaryDisplay: string
    loadingDisplays?: string
    verticalPositionTitle: string
    verticalPositionDesc: string
    top: string
    center: string
    bottom: string
    left?: string
    right?: string
    triggerZone: string
    edgeLocationHintTitle: string
    edgeLocationHintDesc: string
    edgeTriggerPositionTitle: string
    edgeTriggerPositionDesc: string
    hoverAreaSizeTitle: string
    hoverAreaSizeDesc: string
    medium: string
    edgeTriggerThicknessTitle: string
    edgeTriggerThicknessDesc: string
    panelHeightTitle: string
    panelHeightDesc: string
  }
  appearance: {
    copyIndicatorTitle: string
    copyIndicatorDesc: string
    indicatorStyleTitle: string
    indicatorStyleDesc: string
    typography: string
    textSizeTitle: string
    textSizeDesc: string
    audioAndFeedback?: string
    small?: string
    normal?: string
    default?: string
    medium: string
    large: string
    cardViewTitle: string
    cardViewDesc: string
    modernCards: string
    compactRows: string
    logoStyle: string
    tickStyle: string
    copyStyle: string
    sparkleStyle: string
    openStyleSelector?: string
    closeStyleSelector?: string
  }
  item: {
    copy: string
    copied?: string
    copiedTimes?: string
    imagePlaceholder?: string
    pinned: string
    pin: string
    unpin: string
    delete: string
    clear: string
    dropToSave: string
    dropToSaveDesc: string
    justNow: string
    ago: string
    expand: string
    textItem: string
    imageItem: string
    fileItem: string
    linkItem: string
    items: string
    recent: string
    expandPinned: string
    collapsePinned: string
    screenshot: string
    ungroup: string
    copyFilePath: string
    moreImages: string
    moreFiles: string
    singleFile: string
    scrollToTop: string
    clearLast1h?: string
    clearLast6h?: string
    clearLast24h?: string
    clearAll?: string
    clearAllConfirm?: string
  }
  emoji?: {
    open: string
    backToClipboard: string
    recents: string
    smileys: string
    people: string
    animals: string
    food: string
    travel: string
    activities: string
    objects: string
    symbols: string
    flags: string
    categories: string
    emptyRecents: string
    skinTone: string
    loadFailed: string
    prevCategory?: string
    nextCategory?: string
    clearRecents?: string
  }
  fileKinds: {
    pdf: string
    word: string
    excel: string
    powerpoint: string
    archive: string
    text: string
    code: string
    audio: string
    video: string
    image: string
    folder?: string
    file: string
  }
  emptyState: {
    shelfEmpty: string
    noResultsFound: string
    shelfEmptyHint: string
    noResultsHint: string
    noClipsFound: string
    copyTypeHint: string
    textClips: string
    links: string
    images: string
    files: string
  }
  onboarding: {
    welcomeTitle: string
    welcomeDesc: string
    collectTitle: string
    collectDesc: string
    dragTitle: string
    dragDesc: string
    stacksTitle: string
    stacksDesc: string
    ungroupTitle: string
    ungroupDesc: string
    mergeTitle: string
    mergeDesc: string
    previewTitle: string
    previewDesc: string
    configTitle: string
    configDesc: string
    skip: string
    back: string
    next: string
    getStarted: string
    extractedCard: string
    dropToExtract: string
    proTips: string
    proTip1: string
    proTip2: string
    proTip3: string
    proTip4: string
  }
  tray: {
    showClipboard: string
    settings: string
    incognito: string
    hoverTrigger: string
    stickTo: string
    left: string
    right: string
    top?: string
    bottom?: string
    display: string
    quit: string
    welcomeTitle: string
    welcomeBody: string
  }
  flyout: {
    copyBeaconStyleTitle: string
    openLink: string
    copyContent: string
    saveFile: string
    extractedFromBundle: string
    itemsCount: string
    selectedCount: string
    selectAll: string
    deselectAll: string
    copySelected: string
    pasteSelected: string
    paste: string
    clearSelection: string
    contentTruncated: string
    clickToPaste: string
    copyText: string
    copyImage: string
    copyFile: string
    clickToPasteDrag: string
    clickToPasteImageDrag?: string
    openInExplorer: string
    copied?: string
    selectItem?: string
    deselectItem?: string
    clickToSelect?: string
    clickToDeselect?: string
    current: string
  }
  toast: {
    copiedToClipboard: string
    itemDeleted: string
    itemPinned: string
    itemUnpinned: string
    settingsSaved: string
    imageUnavailable?: string
    fileUnavailable?: string
    launchBlockedByWindows?: string
    launchUpdateFailed?: string
    shortcutUpdated?: string
    deleteFailed?: string
    clearFailed?: string
    pasteFallback?: string
    splitStacks?: string
    mergeTextLinks?: string
    mergeImagesFull?: string
    mergeFilesFull?: string
    mergeIncompatible?: string
  }
  groups?: {
    feedback?: string
    aboutEdgeDrop?: string
    general?: string
    startup?: string
    privacy?: string
    hoverActivation?: string
    keyboardShortcut?: string
    fullscreenProtection?: string
    clipboardBehaviour?: string
    restartCleanup?: string
    storageCapacity?: string
    autoDelete?: string
    updates?: string
    placement?: string
    displayMonitor?: string
    locationHint?: string
    hoverZoneLength?: string
    triggerThickness?: string
    copyBeacon?: string
    beaconStyle?: string
    audioFeedback?: string
    alignment?: string
    triggerPosition?: string
    panelHeight?: string
    textSize?: string
    languageSelectDesc?: string
    toggleHotkeyPressDesc?: string
    edgeHintPulseDesc?: string
  }
  footer: {
    communityAndSupport: string
    feedbackTitle: string
    feedbackDesc: string
    submitFeedback: string
    applicationGroup: string
    quitTitle: string
    quitDesc: string
    supportTagline?: string
    supportPromo: string
    supportOnKofi: string
    starOnGithub: string
    reviewOnStore?: string
    githubPromo: string
    version: string
  }
}

export interface LanguageMeta {
  code: string
  name: string
  nativeName: string
  rtl?: boolean
}

export const LANGUAGES: LanguageMeta[] = [
  {
    "code": "es",
    "name": "Spanish",
    "nativeName": "Español"
  }
];

export const es: TranslationKeys = {
  "filters": {
    "title": "Filtros",
    "colors": "Colores",
    "all": "Todos",
    "text": "Texto",
    "links": "Enlaces",
    "images": "Imágenes",
    "files": "Archivos"
  },
  "tabs": {
    "storageRetention": "Almacenamiento y retención",
    "clipboardRules": "Reglas del portapapeles",
    "activationShortcuts": "Atajos y activación por desplazamiento",
    "generalStartup": "General e inicio",
    "updates": "Actualizaciones",
    "behaviour": "Comportamiento",
    "position": "Posición",
    "appearance": "Apariencia"
  },
  "header": {
    "searchPlaceholder": "Buscar en el historial...",
    "settings": "Configuración",
    "close": "Cerrar",
    "whatsNew": "Novedades"
  },
  "behaviour": {
    "restartFailed": "Error al reiniciar",
    "restarting": "Reiniciando...",
    "restart": "Reiniciar",
    "update": "Actualizar",
    "updateLabelAvailable": "NUEVA ACTUALIZACIÓN DISPONIBLE",
    "updateLabelDownloading": "DESCARGANDO ACTUALIZACIÓN",
    "updateLabelReady": "ACTUALIZACIÓN LISTA PARA INSTALAR",
    "updateModeNotifyDesc": "Notificar cuando haya actualizaciones disponibles sin descargarlas",
    "updateModeOff": "Desactivado",
    "updateModeNotify": "Notificarme",
    "updateModeAuto": "Automático",
    "languageTitle": "Idioma",
    "languageDesc": "Selecciona el idioma de la interfaz para menús y controles del sistema",
    "systemDefault": "Predeterminado del sistema (Auto)",
    "launchAtLoginTitle": "Iniciar al iniciar sesión",
    "launchAtLoginDesc": "Comenzar en silencio en segundo plano al encender el equipo",
    "incognitoTitle": "Modo incógnito",
    "incognitoDesc": "Pausar temporalmente la captura de nuevos elementos del portapapeles",
    "hoverActivationTitle": "Activación al pasar el cursor",
    "hoverActivationDescOn": "Deslizar para abrir el panel al acercar el cursor al borde de la pantalla",
    "hoverActivationDescOff": "Activación en pausa. Usa Alt + C para abrir",
    "disabledHoverOff": "Deshabilitado porque Activación al pasar el cursor está desactivada",
    "fullscreenProtectionTitle": "Protección de pantalla completa",
    "fullscreenProtectionDesc": "Pausar automáticamente el borde al jugar o ver vídeos a pantalla completa",
    "clearUnpinnedTitle": "Borrar no fijados al reiniciar",
    "clearUnpinnedDesc": "Eliminar elementos no fijados cada vez que se reinicia la aplicación",
    "soundEffectsTitle": "Efectos de sonido",
    "soundEffectsDesc": "Reproducir audio táctil para interruptores, deslizadores y clics de botones",
    "autoUpdatesTitle": "Actualizaciones automáticas",
    "autoUpdatesDescOn": "Buscar y descargar actualizaciones automáticamente en segundo plano",
    "autoUpdatesDescOff": "Búsquedas en segundo plano en pausa. Comprueba manualmente más abajo",
    "checkForUpdates": "Buscar actualizaciones",
    "checkingForUpdates": "Comprobando actualizaciones en GitHub...",
    "isUpToDate": "✓ Edge-Drop está actualizado",
    "checkAgain": "Comprobar de nuevo",
    "tryAgain": "Intentar de nuevo",
    "updateCheckFailed": "Error al buscar actualizaciones",
    "updateAvailableTitle": "¡Edge-Drop v{version} está disponible!",
    "updateAvailableDesc": "Hay una versión más reciente en GitHub. ¿Quieres descargar y actualizar ahora?",
    "downloadAndUpdate": "Descargar y actualizar",
    "skip": "Omitir",
    "downloadingUpdate": "Descargando el paquete de actualización en segundo plano...",
    "downloadingWithPercent": "Descargando actualización... ({percent}%)",
    "updateReadyTitle": "Actualización v{version} lista",
    "updateReadyDesc": "Haz clic para reiniciar Edge-Drop y aplicar la actualización.",
    "restartToUpdate": "Reiniciar para actualizar",
    "restartToUpdateBelow": "Reiniciar para actualizar más abajo",
    "newUpdateAvailableBelow": "Nueva actualización disponible más abajo",
    "autoDeleteTitle": "Temporizador de eliminación automática",
    "autoDeleteDesc": "Eliminar automáticamente elementos copiados (conserva los fijados)",
    "never": "Nunca",
    "capacityTitle": "Capacidad del historial",
    "capacityDesc": "Máximo de elementos no fijados almacenados en el historial",
    "movePastedToTopTitle": "Mover los elementos pegados arriba",
    "movePastedToTopDesc": "Reordena los elementos no fijados al principio de Recientes cada vez que los pegues",
    "toggleHotkeyTitle": "Atajo global",
    "toggleHotkeyDesc": "Establece una combinación de teclas personalizada para abrir o cerrar la bandeja desde cualquier lugar",
    "hotkeyEdit": "Editar",
    "hotkeyRecording": "Pulsa la combinación de teclas...",
    "hotkeyCancel": "Cancelar",
    "hotkeyReset": "Restablecer al valor predeterminado ({shortcut})"
  },
  "position": {
    "right": "Derecha",
    "left": "Izquierda",
    "horizontalPositionDesc": "Ajustar la alineación horizontal a lo largo del borde de la pantalla",
    "horizontalPositionTitle": "Posición horizontal",
    "bottomEdge": "Borde inferior",
    "topEdge": "Borde superior",
    "edgePlacementTitle": "Borde de la pantalla",
    "edgePlacementDesc": "Elegí dónde ubicar el portapapeles de Whispera.",
    "leftEdge": "Borde izquierdo",
    "rightEdge": "Borde derecho",
    "displayTitle": "Pantalla",
    "displayDesc": "Elige a qué monitor se acopla Edge-Drop",
    "primaryDisplay": "Pantalla principal",
    "loadingDisplays": "Cargando...",
    "verticalPositionTitle": "Posición vertical",
    "verticalPositionDesc": "Ajusta la alineación vertical a lo largo del borde de la pantalla",
    "top": "Arriba",
    "center": "Centro",
    "bottom": "Abajo",
    "triggerZone": "Zona de activación",
    "edgeLocationHintTitle": "Indicador de posición en el borde",
    "edgeLocationHintDesc": "Iluminar sutilmente el indicador del borde al tocarlo en una posición incorrecta",
    "edgeTriggerPositionTitle": "Posición del activador de borde",
    "edgeTriggerPositionDesc": "Ubicación de la franja de activación por desplazamiento relativa al panel",
    "hoverAreaSizeTitle": "Tamaño del área de desplazamiento",
    "hoverAreaSizeDesc": "Tamaño del área de desplazamiento en el borde de la pantalla",
    "medium": "Medio",
    "edgeTriggerThicknessTitle": "Grosor del activador de borde",
    "edgeTriggerThicknessDesc": "Grosor físico de la franja invisible de activación",
    "panelHeightTitle": "Altura del panel",
    "panelHeightDesc": "Tamaño vertical del panel del portapapeles"
  },
  "appearance": {
    "closeStyleSelector": "Cerrar selector de estilo del indicador",
    "openStyleSelector": "Abrir selector de estilo del indicador",
    "copyIndicatorTitle": "Indicador de copia",
    "copyIndicatorDesc": "Mostrar un indicador visual sutil en el borde al copiar",
    "indicatorStyleTitle": "Estilo del indicador",
    "indicatorStyleDesc": "Elige el estilo visual del indicador de copia en el borde",
    "typography": "Tipografía",
    "textSizeTitle": "Tamaño del texto",
    "textSizeDesc": "Ajusta la escala tipográfica de la interfaz en Edge-Drop",
    "audioAndFeedback": "Audio y respuesta",
    "small": "Pequeño",
    "normal": "Normal",
    "medium": "Medio",
    "large": "Grande",
    "cardViewTitle": "Disposición de tarjetas",
    "cardViewDesc": "Alternar entre tarjetas modernas o filas compactas",
    "modernCards": "Tarjetas modernas",
    "compactRows": "Filas compactas",
    "logoStyle": "Logo",
    "tickStyle": "Marca",
    "copyStyle": "Copiar",
    "sparkleStyle": "Destello"
  },
  "item": {
    "copiedTimes": "Copiado {count} veces",
    "copy": "Copiar",
    "copied": "copiado",
    "imagePlaceholder": "imagen",
    "pinned": "FIJADO",
    "pin": "Fijar",
    "unpin": "Desfijar",
    "delete": "Eliminar",
    "clear": "Borrar",
    "dropToSave": "Soltar para guardar",
    "dropToSaveDesc": "Cualquier archivo, imagen, enlace o texto",
    "justNow": "justo ahora",
    "ago": "atrás",
    "expand": "Expandir",
    "textItem": "Texto",
    "imageItem": "Imagen",
    "fileItem": "Archivo",
    "linkItem": "Enlace",
    "items": "elementos",
    "recent": "RECIENTES",
    "expandPinned": "Expandir elementos fijados",
    "collapsePinned": "Contraer elementos fijados",
    "screenshot": "Captura de pantalla",
    "ungroup": "Sacar de la colección",
    "copyFilePath": "Copiar ruta del archivo",
    "moreImages": "+{count} imágenes más",
    "moreFiles": "+{count} archivos más",
    "singleFile": "1 archivo",
    "scrollToTop": "Volver arriba",
    "clearLast1h": "Borrar la última hora",
    "clearLast6h": "Borrar las últimas 6 horas",
    "clearLast24h": "Borrar las últimas 24 horas",
    "clearAll": "Borrar todo el historial",
    "clearAllConfirm": "Toca de nuevo para confirmar"
  },
  "emoji": {
    "open": "Emoji",
    "backToClipboard": "Portapapeles",
    "recents": "Recientes",
    "smileys": "Emoticonos",
    "people": "Personas",
    "animals": "Animales",
    "food": "Comida",
    "travel": "Viajes",
    "activities": "Actividades",
    "objects": "Objetos",
    "symbols": "Símbolos",
    "flags": "Banderas",
    "categories": "Categorías de emoji",
    "emptyRecents": "Los emojis pegados aparecerán aquí",
    "skinTone": "Tono de piel",
    "loadFailed": "No se pudieron cargar los emojis",
    "prevCategory": "Categoría anterior",
    "nextCategory": "Categoría siguiente",
    "clearRecents": "Borrar recientes"
  },
  "fileKinds": {
    "pdf": "PDF",
    "word": "Word",
    "excel": "Excel",
    "powerpoint": "Diapositivas",
    "archive": "Archivo comprimido",
    "text": "Texto",
    "code": "Código",
    "audio": "Audio",
    "video": "Vídeo",
    "image": "Imagen",
    "folder": "Carpeta",
    "file": "Archivo"
  },
  "emptyState": {
    "shelfEmpty": "El panel está vacío",
    "noResultsFound": "No se encontraron resultados",
    "shelfEmptyHint": "Copia algo o arrastra archivos aquí para empezar",
    "noResultsHint": "Prueba con otra palabra o borra la búsqueda",
    "noClipsFound": "No se encontraron {type}",
    "copyTypeHint": "Copia {type} o vuelve a Todos",
    "textClips": "fragmentos de texto",
    "links": "enlaces",
    "images": "imágenes",
    "files": "archivos"
  },
  "onboarding": {
    "welcomeTitle": "Te damos la bienvenida a Edge-Drop",
    "welcomeDesc": "Edge-Drop permanece oculto en el borde izquierdo de la pantalla. Simplemente mueve el ratón al borde izquierdo para abrir el panel y aléjalo para ocultarlo.",
    "collectTitle": "Capturar cualquier cosa",
    "collectDesc": "Cada vez que pulsas Ctrl+C para copiar texto, imágenes o archivos, Edge-Drop los captura y guarda automáticamente en segundo plano.",
    "dragTitle": "Arrastrar y soltar en cualquier lugar",
    "dragDesc": "¿Necesitas usar un elemento? Abre el panel y arrastra la tarjeta directamente a cualquier aplicación, carpeta o documento.",
    "stacksTitle": "Explorar pilas de archivos",
    "stacksDesc": "Copiar varios archivos los agrupa en una pila. Puedes arrastrar toda la pila o hacer clic para ver y extraer archivos individuales.",
    "ungroupTitle": "Separar y dividir pilas",
    "ungroupDesc": "¿Quieres separar elementos de una pila? Haz clic para expandirla y arrastra cualquier subelemento al borde izquierdo de la pantalla. Aparecerá una barra coral brillante; suelta el elemento sobre ella para extraerlo como tarjeta independiente.",
    "mergeTitle": "Combinar y fusionar elementos",
    "mergeDesc": "Combina tarjetas independientes de archivos o imágenes arrastrándolas directamente unas sobre otras. Esto organiza tu panel agrupando recursos relacionados en una pila.",
    "previewTitle": "Panel de vista previa",
    "previewDesc": "Haz clic en el botón de vista previa de cualquier tarjeta para abrir un panel lateral. Inspecciona imágenes de alta resolución, explora colecciones de archivos, lee fragmentos largos de texto o arrastra elementos directamente desde la vista previa.",
    "configTitle": "Configura tu portapapeles",
    "configDesc": "Personaliza cómo funciona Edge-Drop para ti.",
    "skip": "Omitir",
    "back": "Atrás",
    "next": "Siguiente",
    "getStarted": "Empezar",
    "extractedCard": "Tarjeta extraída",
    "dropToExtract": "Soltar para extraer como tarjeta independiente",
    "proTips": "Consejos",
    "proTip1": "Pulsa Alt + C para abrir o cerrar el panel al instante.",
    "proTip2": "Accede a la configuración en cualquier momento con el icono de engranaje (arriba a la derecha).",
    "proTip3": "Arrastra y suelta archivos en el borde izquierdo para añadirlos.",
    "proTip4": "Haz clic en un cuadro de texto y luego en un elemento del portapapeles para pegarlo automáticamente."
  },
  "tray": {
    "bottom": "Abajo",
    "top": "Arriba",
    "showClipboard": "Mostrar portapapeles",
    "settings": "Configuración",
    "incognito": "Incógnito (pausar captura)",
    "hoverTrigger": "Activación por desplazamiento (abrir al pasar)",
    "stickTo": "Anclar a",
    "left": "Izquierda",
    "right": "Derecha",
    "display": "Pantalla",
    "quit": "Salir de Edge-Drop",
    "welcomeTitle": "Panel de portapapeles Edge-Drop",
    "welcomeBody": "Pasa el cursor por el centro del borde izquierdo de la pantalla o pulsa Alt+C para deslizar y abrir tu panel."
  },
  "flyout": {
    "clickToDeselect": "Haz clic para deseleccionar",
    "clickToSelect": "Haz clic para seleccionar",
    "deselectItem": "Deseleccionar elemento",
    "selectItem": "Seleccionar elemento",
    "copied": "¡Copiado!",
    "clickToPasteImageDrag": "Haz clic para pegar la imagen · Arrastra para mover",
    "copyBeaconStyleTitle": "Estilo del indicador de copia",
    "openLink": "Abrir enlace",
    "copyContent": "Copiar contenido",
    "saveFile": "Guardar archivo",
    "extractedFromBundle": "Extraído de la pila de archivos",
    "itemsCount": "{count} elementos",
    "selectedCount": "{count} seleccionados",
    "selectAll": "Seleccionar todo",
    "deselectAll": "Deseleccionar todo",
    "copySelected": "Copiar seleccionados",
    "pasteSelected": "Pegar seleccionados",
    "paste": "Pegar",
    "clearSelection": "Borrar selección",
    "contentTruncated": "… (contenido truncado)",
    "clickToPaste": "Haz clic para pegar",
    "copyText": "Copiar texto",
    "copyImage": "Copiar imagen",
    "copyFile": "Copiar archivo",
    "clickToPasteDrag": "Haz clic para pegar · Arrastra para mover",
    "openInExplorer": "Abrir ubicación en el Explorador",
    "current": "Actual"
  },
  "toast": {
    "mergeIncompatible": "No se pueden combinar diferentes tipos de elementos",
    "mergeFilesFull": "Un paquete de carpetas puede contener un máximo de 10 archivos",
    "mergeImagesFull": "Una colección de imágenes puede contener un máximo de 10 elementos",
    "mergeTextLinks": "El texto y los enlaces no se pueden agrupar juntos",
    "splitStacks": "Dividido en {count} grupos (máx. 10 cada uno)",
    "pasteFallback": "Portapapeles listo — haz clic en tu aplicación y pulsa Ctrl+V para pegar",
    "clearFailed": "No se pudo borrar el historial. Inténtalo de nuevo.",
    "deleteFailed": "No se pudo eliminar este elemento. Inténtalo de nuevo.",
    "copiedToClipboard": "Copiado al portapapeles",
    "itemDeleted": "Elemento eliminado",
    "itemPinned": "Elemento fijado",
    "itemUnpinned": "Elemento desfijado",
    "settingsSaved": "Configuración guardada",
    "imageUnavailable": "La imagen original ya no está disponible",
    "fileUnavailable": "El archivo original ya no está disponible",
    "launchBlockedByWindows": "Windows bloqueó el inicio de sesión automático. Activa Edge-Drop en Configuración → Aplicaciones → Inicio.",
    "launchUpdateFailed": "No se pudo actualizar el inicio de sesión automático.",
    "shortcutUpdated": "Atajo global establecido en {shortcut}"
  },
  "footer": {
    "supportTagline": "Portapapeles 100 % gratuito y de código abierto",
    "communityAndSupport": "Comunidad y soporte",
    "feedbackTitle": "Comentarios y problemas",
    "feedbackDesc": "Informa de errores o sugiere funciones en GitHub",
    "submitFeedback": "Enviar comentarios ↗",
    "applicationGroup": "Aplicación",
    "quitTitle": "Salir de Edge-Drop",
    "quitDesc": "Cerrar la aplicación y detener el proceso en segundo plano",
    "starOnGithub": "Estrella en GitHub",
    "reviewOnStore": "Dejar una reseña en Microsoft Store",
    "githubPromo": "Si te gusta Edge-Drop, ¡considera darle una estrella en GitHub!",
    "version": "Versión",
    "supportPromo": "Edge-Drop es 100 % gratuito y de código abierto. Si te ayuda en tu trabajo diario, considera apoyar su desarrollo para hacerlo aún mejor.",
    "supportOnKofi": "Apoyar en Ko-fi"
  },
  "groups": {
    "feedback": "COMENTARIOS",
    "aboutEdgeDrop": "SOBRE EDGE-DROP",
    "general": "GENERAL",
    "startup": "INICIO",
    "privacy": "PRIVACIDAD",
    "hoverActivation": "ACTIVACIÓN POR DESPLAZAMIENTO",
    "keyboardShortcut": "ATAJO DE TECLADO",
    "fullscreenProtection": "PROTECCIÓN DE PANTALLA COMPLETA",
    "clipboardBehaviour": "COMPORTAMIENTO DEL PORTAPAPELES",
    "restartCleanup": "LIMPIEZA AL REINICIAR",
    "storageCapacity": "CAPACIDAD DE ALMACENAMIENTO",
    "autoDelete": "ELIMINACIÓN AUTOMÁTICA",
    "updates": "ACTUALIZACIONES",
    "placement": "UBICACIÓN",
    "displayMonitor": "MONITOR DE PANTALLA",
    "locationHint": "INDICADOR DE UBICACIÓN",
    "hoverZoneLength": "LONGITUD DE LA ZONA DE DESPLAZAMIENTO",
    "triggerThickness": "GROSOR DEL ACTIVADOR",
    "copyBeacon": "INDICADOR DE COPIA",
    "beaconStyle": "ESTILO DEL INDICADOR",
    "audioFeedback": "RESPUESTA DE AUDIO",
    "alignment": "ALINEACIÓN",
    "triggerPosition": "POSICIÓN DEL ACTIVADOR",
    "panelHeight": "ALTURA DEL PANEL",
    "textSize": "TAMAÑO DEL TEXTO",
    "languageSelectDesc": "Seleccionar idioma de visualización de la aplicación",
    "toggleHotkeyPressDesc": "Pulsa en cualquier lugar para activar o desactivar Edge-Drop",
    "edgeHintPulseDesc": "Pulso del indicador a lo largo del borde para señalar la posición del panel",
  },
};
