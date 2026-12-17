import {pathToFileURL} from 'node:url';
import {seed} from './journal.mjs';

await seed(await import(pathToFileURL(process.argv[2])));
