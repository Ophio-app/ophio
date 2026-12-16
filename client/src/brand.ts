// SPDX-License-Identifier: Apache-2.0
//
// Every product-identity string the interface shows or depends on. Nothing else
// in the client may hard-code them.

/** Display name of the product. */
export const PRODUCT_NAME = "Øphio";

/** Name of the program people install on their computer, and the command they type. */
export const PROGRAM_NAME = "ophio";

/** URL scheme of pairing links; must match crates/companion PAIR_SCHEME. */
export const PAIRING_SCHEME = "ophio";

/** Public source repository, not a build or development repository. */
export const PUBLIC_REPOSITORY = "ophio-app/ophio";
export const PUBLIC_REPOSITORY_URL = `https://github.com/${PUBLIC_REPOSITORY}`;
