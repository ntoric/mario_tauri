// Native (desktop) sign-in with a cloud-issued device key.
//
// The device key never reaches JavaScript: the Rust layer performs the cloud
// login, stores the key encrypted, and hands back only an ordinary session
// token + user. In a plain browser everything here reports "not native" and
// the existing web login is used unchanged.
//
// Deliberately imports nothing from stores/api to avoid import cycles.

import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';

export interface NativeSession {
  token: string;
  user: any;
}

export interface RestoreResult {
  authenticated: boolean;
  token?: string | null;
  user?: any;
  offline: boolean;
  reason?: string | null;
}

function isTauri(): boolean {
  return typeof window !== 'undefined' && ('__TAURI_INTERNALS__' in window || '__TAURI__' in window);
}

let available: Promise<boolean> | null = null;

/** Native sign-in is used when running in the desktop app with a working
 *  local DB (where the encrypted key lives). */
export function hasNativeAuth(): Promise<boolean> {
  if (!available) {
    available = isTauri()
      ? invoke('local_db_info').then(() => true, () => false)
      : Promise.resolve(false);
  }
  return available;
}

/** Fall back to the web login (native auth engine not running). */
export function disableNativeAuth() {
  available = Promise.resolve(false);
}

const asError = (e: unknown) => (e instanceof Error ? e : new Error(String(e)));

export async function nativeLogin(apiUrl: string, username: string, password: string): Promise<NativeSession> {
  try {
    return await invoke<NativeSession>('auth_login', { apiUrl, username, password });
  } catch (e) {
    throw asError(e);
  }
}

export function nativeRestore(apiUrl: string): Promise<RestoreResult> {
  return invoke<RestoreResult>('auth_restore', { apiUrl });
}

export async function nativeLogout(token: string | null): Promise<void> {
  try {
    await invoke('auth_logout', { token });
  } catch (e) {
    console.warn('[nativeAuth] logout:', e);
  }
}

let refreshing: Promise<NativeSession | null> | null = null;

/** Get a new session from the device key after a 401. Concurrent callers
 *  share one request. Resolves null if the key was rejected or the server is
 *  unreachable (a rejection also fires `auth-revoked`). */
export function nativeRefreshSession(): Promise<NativeSession | null> {
  if (!refreshing) {
    refreshing = invoke<NativeSession>('auth_refresh_session')
      .catch((e) => {
        console.warn('[nativeAuth] session refresh failed:', e);
        return null;
      })
      .finally(() => {
        refreshing = null;
      });
  }
  return refreshing;
}

export async function onAuthRevoked(cb: (reason: string) => void): Promise<UnlistenFn> {
  if (!(await hasNativeAuth())) return () => {};
  return listen<{ reason: string }>('auth-revoked', (e) => cb(e.payload.reason));
}

export async function onAuthSession(cb: (s: NativeSession) => void): Promise<UnlistenFn> {
  if (!(await hasNativeAuth())) return () => {};
  return listen<NativeSession>('auth-session', (e) => cb(e.payload));
}

export async function onAuthUser(cb: (user: any) => void): Promise<UnlistenFn> {
  if (!(await hasNativeAuth())) return () => {};
  return listen<any>('auth-user', (e) => cb(e.payload));
}
