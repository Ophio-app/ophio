// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

internal fun localNetworkRequestResult(
    granted: Boolean,
    raw: Boolean?,
    hadRationale: Boolean,
    hasRationale: Boolean,
): String = when {
    granted -> "granted"
    // Some Android permission dialogs report false even when closed without a
    // decision. An actual first refusal adds rationale; the final one removes it.
    raw == false && hadRationale != hasRationale -> "denied"
    else -> "not_shown"
}
