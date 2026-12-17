// SPDX-License-Identifier: MIT
import { imported } from "./dependency.js";
postMessage(`worker ${imported}`);
