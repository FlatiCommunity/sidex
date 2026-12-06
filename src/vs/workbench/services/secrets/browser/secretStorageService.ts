/*---------------------------------------------------------------------------------------------
 *  SideX - Secret storage backed by the native secret store.
 *
 *  Desktop secret reads and writes flow through the `sidex-auth` crate.
 *  Browser-only sessions use the base class's in-memory storage.
 *--------------------------------------------------------------------------------------------*/

import { IEncryptionService } from '../../../../platform/encryption/common/encryptionService.js';
import { InstantiationType, registerSingleton } from '../../../../platform/instantiation/common/extensions.js';
import { ILogService } from '../../../../platform/log/common/log.js';
import { BaseSecretStorageService, ISecretStorageService } from '../../../../platform/secrets/common/secrets.js';
import { IStorageService } from '../../../../platform/storage/common/storage.js';

interface TauriCore {
	invoke<T = unknown>(cmd: string, args?: Record<string, unknown>): Promise<T>;
}

interface TauriRuntime {
	__TAURI_INTERNALS__?: unknown;
	__TAURI_INVOKE__?: TauriCore['invoke'];
	__TAURI__?: { core?: TauriCore };
	isTauri?: boolean;
}

export class BrowserSecretStorageService extends BaseSecretStorageService {
	private readonly _runtime = globalThis as TauriRuntime;
	private readonly _native = this._runtime.__TAURI_INTERNALS__ !== undefined
		|| typeof this._runtime.__TAURI_INVOKE__ === 'function'
		|| typeof this._runtime.__TAURI__?.core?.invoke === 'function'
		|| this._runtime.isTauri === true;

	constructor(
		@IStorageService storageService: IStorageService,
		@IEncryptionService encryptionService: IEncryptionService,
		@ILogService logService: ILogService
	) {
		// Браузер без native runtime использует только память.
		super(true, storageService, encryptionService, logService);
	}

	override get type(): 'in-memory' | 'persisted' | 'unknown' {
		return this._native ? 'unknown' : 'in-memory';
	}

	private async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
		if (typeof this._runtime.__TAURI_INVOKE__ === 'function') {
			return this._runtime.__TAURI_INVOKE__<T>(cmd, args);
		}
		if (this._runtime.__TAURI__?.core?.invoke) {
			return this._runtime.__TAURI__.core.invoke<T>(cmd, args);
		}
		const { invoke } = await import('@tauri-apps/api/core');
		return invoke<T>(cmd, args);
	}

	override async get(key: string): Promise<string | undefined> {
		if (!this._native) {
			return super.get(key);
		}
		return this._sequencer.queue(key, async () => {
			const value = await this.invoke<string | null>('secret_get', { key });
			return value ?? undefined;
		});
	}

	override async set(key: string, value: string): Promise<void> {
		if (!this._native) {
			return super.set(key, value);
		}
		await this._sequencer.queue(key, async () => {
			await this.invoke<void>('secret_set', { key, value });
			this.onDidChangeSecretEmitter.fire(key);
		});
	}

	override async delete(key: string): Promise<void> {
		if (!this._native) {
			return super.delete(key);
		}
		await this._sequencer.queue(key, async () => {
			await this.invoke<void>('secret_delete', { key });
			this.onDidChangeSecretEmitter.fire(key);
		});
	}

	override async keys(): Promise<string[]> {
		return this._native ? this.invoke<string[]>('secret_keys') : super.keys();
	}
}

registerSingleton(ISecretStorageService, BrowserSecretStorageService as any, InstantiationType.Delayed);
