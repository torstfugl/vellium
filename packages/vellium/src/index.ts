// SPDX-License-Identifier: MIT
export {
  defineConfig,
  findConfigFile,
  resolveConfig,
  validateConfig,
} from "./config.js";
export type {
  VelliumBuildConfig,
  VelliumDistributionConfig,
  VelliumConfig,
  VelliumNetworkConfig,
  VelliumUpdaterConfig,
  VelliumWindowConfig,
  ResolvedVelliumConfig,
} from "./config.js";
export type {VelliumFileAssociation, VelliumShellConfig, ResolvedShellConfig} from "./shell-config.js";
