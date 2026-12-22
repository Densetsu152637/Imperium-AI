import { parentPort, workerData } from 'node:worker_threads';
import { shellGuard } from './shell-guard.mjs';

parentPort.postMessage(shellGuard(workerData));
