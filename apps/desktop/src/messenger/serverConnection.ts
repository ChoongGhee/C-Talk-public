import { invoke } from '@tauri-apps/api/core'

export type ServerAddress = { host: string; port: number }
export type CertificatePreview = { origin: string; fingerprint: string; previousFingerprint: string | null }

export const serverSettings = {
  current: () => invoke<ServerAddress | null>('current_server_address'),
  preview: (host: string, port: number) => invoke<CertificatePreview>('preview_server_certificate', { host, port }),
  save: (host: string, port: number, fingerprint: string) => invoke<void>('save_server_settings', { host, port, fingerprint }),
}
