import {
  type LandingDiff,
  signingFields,
  userIdsHoldEmail,
} from "@angelia/client";
import { Icon } from "@angelia/ui";
import { Link, useNavigate, useParams } from "@tanstack/react-router";

import { platform } from "../platform.ts";
import {
  cancelSigning,
  declineSigning,
  type DiffView,
  EXPIRY_MS,
  type KeyView,
  signable,
  signingBlockers,
  signRequest,
  useSettledSigning,
  useSigningRequest,
  useSigningRequests,
} from "../signing.ts";

const LINE_KINDS: Readonly<Record<string, string>> = {
  "+": "added",
  "-": "removed",
  "@": "hunk",
};

/** The banner above the open view for each request waiting on this device. */
export function SigningRequests() {
  const requests = useSigningRequests();
  if (requests.length === 0) return null;
  return (
    <ul className="signing-requests" aria-label="Signing requests">
      {requests.map(({ review: { binding } }) => (
        <li key={binding.nonce} className="banner notice">
          <Icon name="lock" /> A landing on <code>{binding.target}</code> waits
          for your signature.{" "}
          <Link to="/signing/$nonce" params={{ nonce: binding.nonce }}>
            Review it
          </Link>
        </li>
      ))}
    </ul>
  );
}

/**
 * The signing screen of ADR 0079, after the Sign mockup. Every commit field
 * is parsed from the payload on this device, and the repository, task and
 * target come from the binding the daemon compares with the answer. Sign
 * hands that payload to the local `gpg` under ADR 0082.
 */
export function SigningPage() {
  const { nonce } = useParams({ strict: false });
  const view = useSigningRequest(nonce);
  const settled = useSettledSigning(nonce);
  const navigate = useNavigate();

  if (!platform.signing)
    return (
      <section className="signing" aria-label="Signing">
        <p className="hint padded">
          Signing happens in the desktop app. This client can review a change
          but cannot sign it.
        </p>
      </section>
    );
  if (view === undefined)
    return (
      <section className="signing" aria-label="Signing">
        {settled === undefined ? (
          <p className="hint padded">
            No signing request {nonce} waits on this device.
          </p>
        ) : (
          <p
            className={settled.signed ? "hint padded" : "error padded"}
            role="status"
          >
            {settled.signed
              ? settled.message
              : `The request ended without a signature. ${settled.message}.`}
          </p>
        )}
      </section>
    );

  const { review, diff, signature } = view;
  const blocked = signingBlockers(view);
  const ready = signable(view);
  const waiting = signature.status === "waiting";
  const branch = review.binding.target.replace(/^refs\/heads\//, "");
  const bytes = new TextEncoder().encode(review.payload).length;

  return (
    <section
      className="signing"
      aria-labelledby="signing-title"
      data-blocked={blocked.length > 0 ? "" : undefined}
    >
      <div className="toolbar">
        <h2 id="signing-title">
          <Icon name="lock" />
          Sign and land on {branch}{" "}
          <span className="phase" role="status">
            {blocked.length > 0
              ? "Signing blocked"
              : waiting
                ? "Waiting for gpg"
                : ready
                  ? "Ready to sign"
                  : "Loading the diff"}
          </span>
        </h2>
        <span className="hint">
          Every commit field is parsed from the raw payload on this device
        </span>
      </div>
      <div className="signing-body">
        {blocked.length > 0 && (
          <section
            className="panel failure"
            role="alert"
            aria-labelledby="blocked-title"
          >
            <h3 id="blocked-title">
              <Icon name="x" />
              Signing is blocked
            </h3>
            <ul>
              {blocked.map((problem) => (
                <li key={problem}>{problem}</li>
              ))}
            </ul>
          </section>
        )}

        <section className="panel" aria-labelledby="commit-title">
          <h3 id="commit-title">Commit</h3>
          <dl className="facts">
            {signingFields(review).map(({ label, value, from }) => (
              <div key={label} className="fact" data-from={from}>
                <dt>{label}</dt>
                <dd>
                  <code>{value}</code>
                </dd>
              </div>
            ))}
          </dl>
          {review.commit !== undefined && (
            <pre className="message" aria-label="Message">
              {review.commit.message}
            </pre>
          )}
        </section>

        <DiffPanel
          diff={diff}
          parent={review.commit?.parents[0] ?? review.binding.parent}
        />

        <details className="panel">
          <summary>
            Raw payload, {bytes} bytes, the exact bytes a signer signs
          </summary>
          <pre aria-label="Raw payload">{review.payload}</pre>
        </details>

        <KeyPanel
          keyView={view.key}
          committer={review.commit?.committer.email}
        />

        {waiting && (
          <section className="panel signing-wait" aria-labelledby="wait-title">
            <h3 id="wait-title">
              <Icon name="lock" />
              Waiting for gpg
            </h3>
            <p>
              Enter the PIN in GnuPG&apos;s own prompt if it asks, then touch
              the YubiKey when it blinks. Angelia never sees the PIN.
            </p>
            <p className="hint">
              The request expires at{" "}
              {new Date(view.received + EXPIRY_MS).toLocaleTimeString()}.
            </p>
          </section>
        )}
        {signature.status === "idle" && signature.note !== undefined && (
          <p className="notice">
            No signature was made, since {signature.note}.
          </p>
        )}

        <div className="actions">
          {waiting ? (
            <button
              type="button"
              className="secondary"
              onClick={() => cancelSigning(review.binding.nonce)}
            >
              <Icon name="x" />
              Cancel
            </button>
          ) : (
            <>
              <button
                type="button"
                disabled={!ready}
                title={
                  ready
                    ? "Sign the payload with the local gpg"
                    : "Signing is blocked until every check passes"
                }
                onClick={() => signRequest(review.binding.nonce)}
              >
                <Icon name="lock" />
                Sign
              </button>
              <button
                type="button"
                className="secondary"
                onClick={() => {
                  declineSigning(review.binding.nonce);
                  void navigate({ to: "/" });
                }}
              >
                <Icon name="x" />
                Decline
              </button>
            </>
          )}
        </div>
      </div>
    </section>
  );
}

function DiffPanel({ diff, parent }: { diff: DiffView; parent: string }) {
  return (
    <section className="panel" aria-labelledby="diff-title">
      <h3 id="diff-title">
        Full diff
        {diff.status === "loaded" && (
          <span className="hint">
            {" "}
            {diff.diff.files} files{" "}
            <span className="card-added">+{diff.diff.added}</span>{" "}
            <span className="card-removed">−{diff.diff.removed}</span>
          </span>
        )}
      </h3>
      {diff.status === "loading" && (
        <p className="hint">Reading the diff from the daemon.</p>
      )}
      {diff.status === "loaded" && <Files diff={diff.diff} parent={parent} />}
    </section>
  );
}

function Files({ diff, parent }: { diff: LandingDiff; parent: string }) {
  return (
    <>
      {diff.base !== parent && (
        <p className="notice">
          The daemon diffs the task base <code>{diff.base}</code>, and the
          target has moved to <code>{parent}</code> since, so this diff also
          holds the target's own changes since the base.
        </p>
      )}
      {diff.changes.map((change) => {
        const path =
          change.new_path == null
            ? change.path
            : `${change.path} → ${change.new_path}`;
        return (
          <div key={path} className="signing-file">
            <code className="signing-path">
              {path} <span className="card-added">+{change.added}</span>{" "}
              <span className="card-removed">−{change.removed}</span>
            </code>
            {change.binary || change.omitted ? (
              <p className="notice">
                {change.binary
                  ? "A binary file, so the diff shows no lines."
                  : "Too large for one page, so the daemon left its lines out."}
              </p>
            ) : (
              <pre aria-label={path}>
                {change.diff
                  .replace(/\n$/, "")
                  .split("\n")
                  .map((line, at) => (
                    <span key={at} data-line={LINE_KINDS[line[0] ?? ""]}>
                      {line}
                      {"\n"}
                    </span>
                  ))}
              </pre>
            )}
          </div>
        );
      })}
    </>
  );
}

/**
 * The key `gpg` signs with, which the app reads from `client.json`. The
 * daemon refuses a signature from a key without the committer's email under
 * ADR 0076, so the panel warns before the user signs with one.
 */
function KeyPanel({
  keyView,
  committer,
}: {
  keyView: KeyView;
  committer: string | undefined;
}) {
  return (
    <section className="panel" aria-labelledby="key-title">
      <h3 id="key-title">Signing key</h3>
      {keyView.status === "loading" && (
        <p className="hint">Reading the signing key from gpg.</p>
      )}
      {keyView.status === "failed" && (
        <p className="notice">The key did not load, since {keyView.error}.</p>
      )}
      {keyView.status === "loaded" &&
        (keyView.key.fingerprint === null ? (
          <p>
            GnuPG&apos;s default key signs, since <code>signing_key</code> in{" "}
            <code>client.json</code> names none.
          </p>
        ) : (
          <>
            <p>
              Key <code>{keyView.key.fingerprint}</code>, which{" "}
              <code>signing_key</code> in <code>client.json</code> names.
            </p>
            {committer !== undefined &&
              !userIdsHoldEmail(keyView.key.userIds, committer) && (
                <p className="notice">
                  This key has no user ID with the committer email{" "}
                  <code>{committer}</code>, so the daemon will refuse its
                  signature.
                </p>
              )}
          </>
        ))}
    </section>
  );
}
