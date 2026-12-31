export const isMac = /Mac|iPhone|iPad/.test(navigator.platform);
export const isLinux = !isMac && /Linux/.test(navigator.platform) && !/Android/.test(navigator.userAgent);
export const isWindows = !isMac && !isLinux;
export const systemName = isMac ? 'macOS' : isLinux ? 'Linux' : 'Windows';
export const commandKey = isMac ? 'Cmd' : 'Ctrl';
export const credentialStore = isMac ? 'Keychain de macOS' : isLinux ? 'el llavero del sistema' : 'Windows';
