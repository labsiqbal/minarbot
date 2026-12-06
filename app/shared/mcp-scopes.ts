// Shared public scope metadata. Never derive grants from this catalog.
import catalog from '../../crates/web/assets/mcp-scopes.json' with { type: 'json' };

export const mcpScopeCatalog = catalog;
export type McpScope = typeof mcpScopeCatalog[number]['id'];
export const mcpScopes: readonly McpScope[] = mcpScopeCatalog.map(scope => scope.id);
