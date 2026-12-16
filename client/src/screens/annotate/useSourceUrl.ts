// SPDX-License-Identifier: Apache-2.0
import { useEffect, useRef, useState } from "react";
import { type SourceDraft } from "../../state/annotations";
import { verifiedSource } from "./derivatives";
export function useSourceUrl(source: SourceDraft | undefined, supplied?: string): {
  url: string | null;
  error: string | null;
} {
  const [state, setState] = useState<{
    bytes: string | null;
    url: string | null;
    error: string | null;
  }>({ bytes: null, url: null, error: null });
  // The bytes this source names. A source is rewritten whenever anything about
  // it changes (included, an upload's id, an undo); only new bytes need
  // reading, hashing and a new address, which would reload a playing video.
  const bytes = source?.blobKey
    ? JSON.stringify([source.blobKey, source.sha256, source.byteSize ?? null])
    : null;
  const latest = useRef(source);
  latest.current = source;
  useEffect(() => {
    let cancelled = false,
      url: string | null = null;
    const current = latest.current;
    if (supplied) return;
    if (!bytes || !current) {
      setState({
        bytes,
        url: null,
        error: "This image isn’t stored on this device.",
      });
      return;
    }
    void verifiedSource(current)
      .then((blob) => {
        if (cancelled) return;
        url = URL.createObjectURL(blob);
        setState({ bytes, url, error: null });
      })
      .catch((error: unknown) => {
        if (!cancelled)
          setState({
            bytes,
            url: null,
            error:
              error instanceof Error
                ? error.message
                : "Device storage couldn’t be opened.",
          });
      });
    return () => {
      cancelled = true;
      if (url) URL.revokeObjectURL(url);
    };
  }, [bytes, supplied]);
  if (supplied) return { url: supplied, error: null };
  return state.bytes === bytes ? state : { url: null, error: null };
}
