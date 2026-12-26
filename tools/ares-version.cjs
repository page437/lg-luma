// webos-cli only accepts major.minor.patch. The TV also installs versions with a suffix,
// and this fork needs one: <version of the original>-p437.<own version>, see sync-version.mjs.
const fs = require('node:fs');
const Module = require('node:module');

const STRICT = String.raw`\.([1-9]\d{0,8}|\d)$/.test(`;
const load = Module._extensions['.js'];
Module._extensions['.js'] = function (module, filename) {
  if (!/@webos-tools[\\/]cli[\\/]lib[\\/]package\.js$/.test(filename))
    return load(module, filename);
  const parts = fs.readFileSync(filename, 'utf8').split(STRICT);
  if (parts.length !== 3)
    throw new Error('webos-cli changed its version check; update ares-version.cjs.');
  module._compile(parts.join(String.raw`\.([1-9]\d{0,8}|\d)(-p437\.[1-9]\d*)?$/.test(`), filename);
};
