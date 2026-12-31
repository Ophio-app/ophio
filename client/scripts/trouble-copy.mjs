// SPDX-License-Identifier: Apache-2.0
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import MagicString from 'magic-string';
import { parseSync, Visitor } from 'vite';

const root = fileURLToPath(new URL('../src', import.meta.url)).replaceAll('\\', '/');
const design = name => `${root}/design/${name}`;
const helpers = '/src/diagnostics/trouble/copy';
const binding = '__ophioNoticeTag';
const nativeControls = new Set(['button', 'a', 'summary', 'select', 'input']);
const interactiveRoles = new Set(['button', 'link', 'checkbox', 'switch', 'radio', 'tab', 'option', 'menuitem', 'menuitemcheckbox', 'menuitemradio', 'treeitem']);

function importedFrom(id, declaration, path, name) {
  const from = declaration.source.value;
  if (!from.startsWith('.')) return undefined;
  const target = resolve(dirname(id), from).replaceAll('\\', '/').replace(/\.tsx?$/, '');
  if (target !== path) return undefined;
  return declaration.specifiers.find(s => s.type === 'ImportSpecifier' && s.importKind === 'value' && s.imported.name === name)?.local.name;
}

// A nested scope may reuse an import's name for something else. If it does,
// leave that name alone in the entire file instead of guessing which binding
// a particular call uses. Native JSX tags don't need this check.
function localBindings(program) {
  const names = new Set();
  function bind(node) {
    if (!node) return;
    switch (node.type) {
      case 'Identifier': names.add(node.name); break;
      case 'ObjectPattern': node.properties.forEach(p => bind(p.type === 'RestElement' ? p.argument : p.value)); break;
      case 'ArrayPattern': node.elements.forEach(bind); break;
      case 'AssignmentPattern': bind(node.left); break;
      case 'RestElement': bind(node.argument); break;
    }
  }
  function fn(node) { bind(node.id); node.params.forEach(bind); }
  new Visitor({
    VariableDeclarator: node => bind(node.id), FunctionDeclaration: fn, FunctionExpression: fn, ArrowFunctionExpression: fn,
    ClassDeclaration: node => bind(node.id), ClassExpression: node => bind(node.id), CatchClause: node => bind(node.param),
  }).visit(program);
  return names;
}

function literal(node) {
  if (node?.type === 'JSXExpressionContainer') return literal(node.expression);
  if (node?.type === 'Literal' && typeof node.value === 'string') return node.value;
  if (node?.type === 'TemplateLiteral' && !node.expressions.length) return node.quasis[0].value.cooked;
  if (node?.type === 'JSXText') return node.value.replace(/\s+/g, ' ').trim();
  return undefined;
}

function childrenText(children) {
  const content = children.filter(child => child.type !== 'JSXText' || child.value.trim());
  return content.length === 1 ? literal(content[0]) : undefined;
}

function fixed(value, limit) {
  if (!value || value.length > limit || /\p{Cc}|:\/\/|&(?:#|\w+;)/u.test(value)) return undefined;
  return value;
}

// Use syntax, not an allowlist of strings. The transform adds a callback ref
// for literal labels on app controls, an opaque token on literal Notice copy,
// and wraps synchronous toast calls with literal wording. The helpers never
// inspect DOM text or compare strings supplied to a running app.
export function troubleProvenance() {
  return {
    name: 'personal-fixed-copy-provenance',
    enforce: 'pre',
    transform: {
      filter: { id: /\/src\/.*\.tsx?$/ },
      handler(source, id) {
        id = id.replaceAll('\\', '/');
        if (!id.startsWith(`${root}/`) || /\/(?:dev|protocol)\//.test(id)
            || (id.includes('/diagnostics/trouble/') && !id.endsWith('.test.tsx'))) return;
        if (!/[<]|\btoast\b/.test(source)) return;
        const { program, errors } = parseSync(id, source);
        if (errors.length) return; // The normal compiler will diagnose invalid syntax.
        const out = new MagicString(source);
        const imports = new Map();
        function use(name) {
          const alias = `__ophioFixed${name}`;
          if (source.includes(alias)) throw new Error(`Conflicting private recorder binding in ${id}`);
          imports.set(name, alias);
          return alias;
        }
        const declarations = program.body.filter(node => node.type === 'ImportDeclaration' && node.importKind === 'value');
        const boundLocally = localBindings(program);
        const localOf = (path, name) => declarations.map(d => importedFrom(id, d, path, name)).find(local => local && !boundLocally.has(local));
        const toast = localOf(design('Toast'), 'toast');
        const notice = localOf(design('Notice'), 'Notice');
        const controls = new Map([
          [localOf(design('Button'), 'Button'), 'children'],
          [localOf(design('Button'), 'IconButton'), 'label'],
          [localOf(design('Chip'), 'Chip'), 'children'],
        ].filter(([local]) => local));
        new Visitor({
          JSXElement(node) {
            const open = node.openingElement;
            if (open.name.type !== 'JSXIdentifier' || open.attributes.some(a => a.type === 'JSXSpreadAttribute')) return;
            const name = open.name.name;
            const attr = name => open.attributes.find(a => a.type === 'JSXAttribute' && a.name.name === name);
            // Insert before the closing delimiter, even if its last expression
            // contains nested JSX. Don't replace any app expression or read it.
            const insert = open.end - (open.selfClosing ? 2 : 1);
            if (name === notice) {
              if (attr(binding)) return;
              const text = fixed(literal(attr('title')?.value), 240) ?? fixed(childrenText(node.children), 240);
              if (text === undefined) return;
              const code = literal(attr('code')?.value);
              const knownCode = /^[\w.:-]{1,100}$/.test(code ?? '') ? `, ${JSON.stringify(code)}` : '';
              out.appendLeft(insert, ` ${binding}={${use('noticeTag')}(${JSON.stringify(text)}${knownCode})}`);
            } else if (controls.has(name) || nativeControls.has(name) || (name[0] === name[0]?.toLowerCase() && interactiveRoles.has(literal(attr('role')?.value)))) {
              if (attr('ref') || attr('aria-labelledby')) return;
              const aria = attr('aria-label');
              const label = aria ? literal(aria.value) : controls.get(name) === 'label'
                ? literal(attr('label')?.value) : childrenText(node.children);
              const text = fixed(label, 80);
              if (text !== undefined) out.appendLeft(insert, ` ref={${use('controlRef')}(${JSON.stringify(text)})}`);
            }
          },
          CallExpression(node) {
            if (node.optional || !toast || node.callee.type !== 'Identifier' || node.callee.name !== toast
                || fixed(literal(node.arguments[0]), 240) === undefined) return;
            // Redirect the whole call so opts (including await) are evaluated
            // before a token is active; never change the value passed to toast.
            out.update(node.callee.start, node.callee.end, use('fixedToast'));
            out.appendLeft(node.arguments[0].start, `${toast}, `);
          },
        }).visit(program);
        if (id === `${design('Notice')}.tsx`) {
          // Keep the source component and its general-purpose diagnostic trail
          // unchanged. Pass the token specifically to its existing effect.
          const fn = program.body.find(n => n.type === 'ExportNamedDeclaration' && n.declaration?.id?.name === 'Notice')?.declaration;
          const props = fn?.params[0];
          if (props?.type !== 'ObjectPattern' || source.includes(binding)) {
            throw new Error('Update the private recorder hook for the design Notice component.');
          }
          const calls = [];
          new Visitor({ CallExpression(node) {
            if (node.callee.type === 'Identifier' && node.callee.name === 'recordNotice') calls.push(node);
          } }).visit(fn.body);
          if (calls.length !== 1) {
            throw new Error('Update the private recorder hook for the design Notice component.');
          }
          out.appendLeft(props.start + 1, ` ${binding}, `);
          out.prependRight(calls[0].start, `${use('withNoticeCopy')}(${binding}, () => `);
          out.appendLeft(calls[0].end, ')');
        }
        if (!imports.size) return;
        out.prepend(`import { ${[...imports].map(([name, alias]) => `${name} as ${alias}`).join(', ')} } from ${JSON.stringify(helpers)};\n`);
        return { code: out.toString(), map: out.generateMap({ source: id, includeContent: true, hires: 'boundary' }) };
      },
    },
  };
}
