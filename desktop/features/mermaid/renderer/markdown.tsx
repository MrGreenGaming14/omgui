import {createMarkdownFenceTransform, createMarkdownPlugin, type MarkdownExtensionNode} from '@astryxdesign/core/Markdown/plugins';
import {MermaidPreview} from './MermaidPreview';

type MermaidFence = MarkdownExtensionNode<'mermaid', 'diagram', string, 'block'>;

const mermaidFenceTransform = createMarkdownFenceTransform<readonly ['mermaid'], MermaidFence>({
  languages: ['mermaid'],
  createNode: ({code}) => ({type: 'extension', plugin: 'mermaid', name: 'diagram', display: 'block', data: code}),
});

const mermaidPlugins = [createMarkdownPlugin<'mermaid', MermaidFence>({
  name: 'mermaid',
  apiVersion: 1,
  transform: (document, context) => mermaidFenceTransform(document, context),
  renderers: {
    diagram: {
      render: ({node}) => <MermaidPreview key={node.data} source={node.data} />,
      toText: node => node.data,
    },
  },
})];

const mermaidFence = /(?:```|~~~)\s*mermaid(?=\s|$)/;

export const mermaidFences = {pattern: mermaidFence, plugins: mermaidPlugins};
