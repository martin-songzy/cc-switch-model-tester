export type Theme = 'light' | 'dark' | 'system';

const storageKey = 'tester.theme';

export function loadTheme(): Theme {
  try {
    const theme = localStorage.getItem(storageKey);
    return theme === 'light' || theme === 'dark' ? theme : 'system';
  } catch {
    return 'system';
  }
}

export function saveTheme(theme: Theme): void {
  try {
    localStorage.setItem(storageKey, theme);
  } catch {
    // 主题仍可应用到当前窗口。
  }
}
