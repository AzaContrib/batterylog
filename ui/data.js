// Desktop reads the same snapshot as the browser, without opening a port.
export async function loadDashboard(days) {
  if (window.__TAURI__) {
    return window.__TAURI__.core.invoke('dashboard', { days });
  }
  const response = await fetch(`/api/dashboard.json?days=${days}`);
  if (!response.ok) throw new Error(await response.text());
  return response.json();
}

// Current battery state, independent of the logged history. Desktop uses
// IPC; the browser fallback polls the local server.
export async function loadLive() {
  if (window.__TAURI__) {
    return window.__TAURI__.core.invoke('live_sample');
  }
  const response = await fetch('/api/live.json', { cache: 'no-store' });
  if (!response.ok) throw new Error(await response.text());
  return response.json();
}
