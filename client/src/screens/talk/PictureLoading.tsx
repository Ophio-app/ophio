// SPDX-License-Identifier: Apache-2.0

/** Holds a picture's place while it loads, or says what it waits for. */
export function PictureLoading({ className, waiting }: { className: string; waiting?: string }) {
  return <div className={className} role="status" aria-label={waiting ? undefined : "Loading"}>
    {waiting ? <span className="picture-waiting">{waiting}</span> : <span className="stateline__spinner" aria-hidden />}
  </div>;
}
