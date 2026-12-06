/*---------------------------------------------------------------------------------------------
 *  SideX Privacy — управление хранилищем секретов KeePassXC.
 *--------------------------------------------------------------------------------------------*/

import * as nls from '../../../../../../nls.js';
import { refreshServerAfterVaultChange } from '../../localServer.js';

type TauriInvoke = (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;
type VaultCommand = 'secret_vault_status' | 'secret_vault_enable' | 'secret_vault_unlock' | 'secret_vault_lock';

interface VaultStatus {
	enabled: boolean;
	unlocked: boolean;
	path: string;
	cleanupPending: number;
	recoveryPending: boolean;
}

function isVaultStatus(value: unknown): value is VaultStatus {
	if (!value || typeof value !== 'object') {
		return false;
	}
	const status = value as Partial<VaultStatus>;
	return typeof status.enabled === 'boolean'
		&& typeof status.unlocked === 'boolean'
		&& (!status.unlocked || status.enabled)
		&& typeof status.path === 'string'
		&& status.path.length > 0
		&& typeof status.cleanupPending === 'number'
		&& Number.isSafeInteger(status.cleanupPending)
		&& status.cleanupPending >= 0
		&& typeof status.recoveryPending === 'boolean';
}

export class SecretVaultSection {
	private readonly _row = document.createElement('div');
	private readonly _overlayObserver: MutationObserver | undefined;
	private _status: VaultStatus | undefined;
	private _busy = false;
	private _failed = false;
	private _disposed = false;

	constructor(parent: HTMLElement, private readonly _invoke: TauriInvoke | null) {
		this._row.className = 'sidex-settings-row';
		this._row.style.cssText = 'align-items:stretch;flex-direction:column;gap:8px;';
		parent.appendChild(this._row);

		// Панель скрывается без dispose; введённые пароли не должны оставаться в скрытом DOM.
		const overlay = this._row.closest<HTMLElement>('.monaco-modal-editor-block');
		if (overlay) {
			this._overlayObserver = new MutationObserver(() => {
				if (overlay.style.display === 'none') {
					this._clearPasswords();
				}
			});
			this._overlayObserver.observe(overlay, { attributes: true, attributeFilter: ['style'] });
		}

		if (this._invoke) {
			void this._run('secret_vault_status');
		} else {
			this._render();
		}
	}

	private _clearPasswords(): void {
		for (const input of this._row.querySelectorAll<HTMLInputElement>('input[type="password"]')) {
			input.value = '';
			input.dispatchEvent(new Event('input'));
		}
	}

	private async _run(command: VaultCommand, passphrase?: string): Promise<void> {
		if (!this._invoke || this._busy || this._disposed) {
			return;
		}
		this._busy = true;
		this._failed = false;
		this._status = undefined;
		this._render();
		try {
			const request = this._invoke(command, passphrase === undefined ? undefined : { passphrase });
			passphrase = undefined;
			const result = await request;
			if (isVaultStatus(result)) {
				this._status = result;
			} else {
				this._failed = true;
			}
		} catch {
			// Ошибка IPC может содержать чувствительные данные. Не выводим её в UI или лог.
			this._failed = true;
		} finally {
			if (command !== 'secret_vault_status') {
				await refreshServerAfterVaultChange();
			}
			passphrase = undefined;
			this._busy = false;
			if (!this._disposed) {
				this._render();
			}
		}
	}

	private _render(): void {
		this._clearPasswords();
		this._row.replaceChildren();
		this._row.setAttribute('aria-busy', String(this._busy));
		const title = document.createElement('div');
		title.className = 'sidex-settings-row-label';
		title.textContent = nls.localize('sidexVaultTitle', 'KeePassXC storage');
		this._row.appendChild(title);
		this._description(nls.localize('sidexVaultDescription', 'Store SideX secrets in a local encrypted KDBX database.'));

		if (!this._invoke) {
			this._description(nls.localize('sidexVaultDesktopOnly', 'Available in the desktop application only.'));
			return;
		}
		if (this._busy) {
			this._description(nls.localize('sidexVaultLoading', 'Waiting for vault status…')).setAttribute('role', 'status');
			const loading = this._button(nls.localize('sidexVaultRefresh', 'Refresh status'), () => {});
			loading.disabled = true;
			this._row.appendChild(loading);
			return;
		}
		const status = this._status;
		if (this._failed || !status) {
			const error = this._description(nls.localize('sidexVaultFailed', 'Vault operation failed. The current storage state is unknown. Refresh the status before trying again.'));
			error.style.color = 'var(--vscode-editorError-foreground)';
			error.setAttribute('role', 'alert');
			this._row.appendChild(this._button(nls.localize('sidexVaultRefresh', 'Refresh status'), () => void this._run('secret_vault_status')));
			return;
		}

		const state = status.recoveryPending
			? nls.localize('sidexVaultRecovery', 'Recovery required')
			: status.unlocked
				? nls.localize('sidexVaultUnlocked', 'Unlocked')
				: status.enabled
					? nls.localize('sidexVaultLocked', 'Locked')
					: nls.localize('sidexVaultDisabled', 'Not enabled');
		this._description(nls.localize('sidexVaultStatus', 'Status: {0}', state)).setAttribute('role', 'status');
		const path = this._description(nls.localize('sidexVaultPath', 'Vault path: {0}', status.path));
		path.style.overflowWrap = 'anywhere';
		if (status.cleanupPending > 0) {
			const warning = this._description(nls.localize('sidexVaultCleanup', 'Legacy secret cleanup is pending ({0}). Lock and unlock the vault to retry cleanup.', status.cleanupPending));
			warning.style.color = 'var(--vscode-editorWarning-foreground)';
		}
		if (status.enabled || status.recoveryPending) {
			this._description(nls.localize('sidexVaultExternalEditing', 'After locking the vault in SideX, you can open the file in KeePassXC for viewing. External edits are unsupported.'));
		}

		if (status.recoveryPending) {
			this._description(nls.localize('sidexVaultRecoveryDescription', 'An existing vault requires recovery. Enter its master password to recover it. Creation is unavailable.'));
			this._passwordAction('secret_vault_unlock');
		} else if (!status.enabled) {
			this._description(nls.localize('sidexVaultMigration', 'Create a new vault and migrate existing secrets. Keep the master password safe; it is required to unlock the database.'));
			this._passwordAction('secret_vault_enable');
		} else if (status.unlocked) {
			this._row.appendChild(this._button(nls.localize('sidexVaultLock', 'Lock vault'), () => void this._run('secret_vault_lock')));
		} else {
			this._passwordAction('secret_vault_unlock');
		}
		this._row.appendChild(this._button(nls.localize('sidexVaultRefresh', 'Refresh status'), () => void this._run('secret_vault_status')));
	}

	private _passwordAction(command: 'secret_vault_enable' | 'secret_vault_unlock'): void {
		const creating = command === 'secret_vault_enable';
		const password = this._passwordInput(nls.localize('sidexVaultMasterPassword', 'Master password'), creating ? 'new-password' : 'current-password');
		const confirmation = creating
			? this._passwordInput(nls.localize('sidexVaultConfirmPassword', 'Confirm master password'), 'new-password')
			: undefined;
		const error = this._description(nls.localize('sidexVaultPasswordMismatch', 'Master passwords do not match.'));
		error.style.color = 'var(--vscode-editorError-foreground)';
		error.setAttribute('role', 'alert');
		error.hidden = true;
		const button = this._button(
			creating ? nls.localize('sidexVaultCreate', 'Create vault and migrate secrets') : nls.localize('sidexVaultUnlock', 'Unlock vault'),
			() => {
				if (!button.disabled && password.value && (!confirmation || password.value === confirmation.value)) {
					void this._run(command, password.value);
				}
			}
		);
		button.classList.add('sidex-settings-btn-primary');
		const update = () => {
			const mismatch = !!confirmation && confirmation.value !== password.value;
			error.hidden = !mismatch || !confirmation?.value;
			button.disabled = !password.value || mismatch || this._busy;
		};
		password.addEventListener('input', update);
		confirmation?.addEventListener('input', update);
		update();
		this._row.appendChild(button);
	}

	private _passwordInput(label: string, autocomplete: 'new-password' | 'current-password'): HTMLInputElement {
		const wrapper = document.createElement('div');
		wrapper.className = 'sidex-input-wrapper';
		const input = document.createElement('input');
		input.type = 'password';
		input.autocomplete = autocomplete;
		input.placeholder = label;
		input.setAttribute('aria-label', label);
		wrapper.appendChild(input);
		this._row.appendChild(wrapper);
		return input;
	}

	private _description(text: string): HTMLDivElement {
		const element = document.createElement('div');
		element.className = 'sidex-settings-row-description';
		element.textContent = text;
		this._row.appendChild(element);
		return element;
	}

	private _button(text: string, onClick: () => void): HTMLButtonElement {
		const button = document.createElement('button');
		button.type = 'button';
		button.className = 'sidex-settings-btn';
		button.style.alignSelf = 'flex-start';
		button.textContent = text;
		button.addEventListener('click', onClick);
		return button;
	}

	dispose(): void {
		this._disposed = true;
		this._overlayObserver?.disconnect();
		this._clearPasswords();
		this._row.remove();
	}
}
