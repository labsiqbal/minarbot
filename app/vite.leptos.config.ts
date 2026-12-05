import { fileURLToPath } from 'node:url';
import { defineConfig } from 'vite';

// Bundles the start scripts and the adapters they import; cargo xtask leptos builds the styles and route configs.
const entrypoints = process.env.MINARBOT_LEPTOS_INPUTS;
if (!entrypoints) throw new Error('Run cargo xtask leptos to build the Leptos clients.');
const input: Record<string, string> = JSON.parse(entrypoints);
const conversation = fileURLToPath(new URL('./src/leptos-conversation.ts', import.meta.url));

export default defineConfig({
  base: '/_leptos/',
  publicDir: false,
  resolve: { alias: {
    'minarbot-conversation-adapter': conversation,
    'minarbot-workflow-markdown': fileURLToPath(new URL('./src/workflow-markdown.ts', import.meta.url)),
  } },
  build: {
    reportCompressedSize: false,
    manifest: true,
    rollupOptions: {
      input,
      output: {
        manualChunks(id) {
          const path = id.replaceAll('\\', '/');
          if (path.includes('/node_modules/marked/') || path.includes('/node_modules/entities/')) return 'markdown-vendor';
        },
        hashCharacters: 'hex',
        entryFileNames: 'assets/[name].[hash:16].js',
        chunkFileNames: 'assets/[name].[hash:16].js',
        assetFileNames: 'assets/[name].[hash:16][extname]',
      },
    },
  },
});
