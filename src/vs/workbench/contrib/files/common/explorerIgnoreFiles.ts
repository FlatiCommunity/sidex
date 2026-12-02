/*---------------------------------------------------------------------------------------------
 *  SideX — per-workspace Explorer ignore file tracking.
 *--------------------------------------------------------------------------------------------*/

import { ResourceMap } from '../../../../base/common/map.js';
import { dirname, IExtUri } from '../../../../base/common/resources.js';
import { TernarySearchTree } from '../../../../base/common/ternarySearchTree.js';
import { URI } from '../../../../base/common/uri.js';
import {
	FileChangesEvent,
	FileChangeType,
	FileSystemProviderCapabilities,
	IFileService
} from '../../../../platform/files/common/files.js';
import { IgnoreFile } from '../../../services/search/common/ignoreFile.js';

export class ExplorerIgnoreFiles {
	private readonly reads: ResourceMap<symbol>;
	private readonly tree: TernarySearchTree<URI, IgnoreFile>;
	private disposed = false;

	constructor(
		private readonly fileService: Pick<IFileService, 'readFile' | 'hasCapability'>,
		extUri: IExtUri,
		private readonly changed: () => void
	) {
		this.reads = new ResourceMap(uri => extUri.getComparisonKey(uri));
		this.tree = TernarySearchTree.forUris(uri => extUri.ignorePathCasing(uri));
	}

	async read(resource: URI, refresh = false): Promise<void> {
		if (this.disposed || (!refresh && this.reads.has(resource))) {
			return;
		}
		const revision = Symbol();
		this.reads.set(resource, revision);
		const directory = dirname(resource);
		let contents: string;
		try {
			contents = (await this.fileService.readFile(resource)).value.toString();
		} catch {
			// Discovery can race a rename or removal. Keep an existing matcher until a successful refresh or deletion.
			if (this.reads.get(resource) === revision && !this.tree.get(directory)) {
				this.reads.delete(resource);
			}
			return;
		}
		if (this.disposed || this.reads.get(resource) !== revision) {
			return;
		}
		const existing = this.tree.get(directory);
		if (existing) {
			existing.updateContents(contents);
		} else {
			const ignoreCase = !this.fileService.hasCapability(resource, FileSystemProviderCapabilities.PathCaseSensitive);
			const parent = this.tree.findSubstr(dirname(directory));
			this.tree.set(directory, new IgnoreFile(contents, directory.path, parent, ignoreCase));
			for (const [nestedDirectory, nested] of this.tree.findSuperstr(directory) ?? []) {
				nested.parent = this.tree.findSubstr(dirname(nestedDirectory));
			}
		}
		this.changed();
	}

	onFilesChanged(event: FileChangesEvent): void {
		const removed = new Set<IgnoreFile>();
		const refresh: URI[] = [];
		for (const resource of this.reads.keys()) {
			if (event.contains(resource, FileChangeType.DELETED)) {
				this.reads.delete(resource);
				const directory = dirname(resource);
				const matcher = this.tree.get(directory);
				if (matcher) {
					removed.add(matcher);
					this.tree.delete(directory);
				}
				if (event.contains(resource, FileChangeType.ADDED)) {
					refresh.push(resource);
				}
			} else if (event.contains(resource, FileChangeType.UPDATED, FileChangeType.ADDED)) {
				refresh.push(resource);
			}
		}
		if (removed.size) {
			for (const [directory, matcher] of this.tree) {
				if (matcher.parent && removed.has(matcher.parent)) {
					matcher.parent = this.tree.findSubstr(dirname(directory));
				}
			}
			this.changed();
		}
		for (const resource of refresh) {
			void this.read(resource, true);
		}
	}

	isIgnored(resource: URI, isDirectory: boolean): boolean {
		const matcher = this.tree.findSubstr(resource);
		const path = resource.path.replace(/\/+$/, '');
		return matcher && path ? !matcher.isPathIncludedInTraversal(path, isDirectory) : false;
	}

	dispose(): void {
		this.disposed = true;
		this.reads.clear();
		this.tree.clear();
	}
}
