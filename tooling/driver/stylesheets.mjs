import {readFileSync} from 'node:fs';
import {registerHooks} from 'node:module';
import {after} from 'node:test';

const stylesheets = registerHooks({
  load(url, context, next) {
    if (!url.endsWith('.css')) return next(url, context);
    const css = readFileSync(new URL(url), 'utf8');
    return {format: 'module', shortCircuit: true, source: `export default ${JSON.stringify(css)}`};
  },
});
after(() => stylesheets.deregister());
