import {
  type DaemonOffer,
  type RegistrationFailure,
  type RegistrationField,
  registrationFailure,
  registrationParams,
} from "@angelia/client";
import type { DaemonId, Repository } from "@angelia/protocol";
import { Icon } from "@angelia/ui";
import { type FormEvent, useState } from "react";

import { registerOnDaemon } from "../new-task.ts";

type Connected = Extract<DaemonOffer, { status: "connected" }>;

/**
 * The registration form of ADR 0094. It offers the daemons that answered
 * the last listing and takes the absolute path, the devShell name and the
 * fallback packages of ADR 0066. A refusal shows the daemon's message beside
 * the field it concerns, and `onRegistered` hears of each repository the
 * daemon accepted.
 */
export function RegisterRepository({
  daemons,
  listing,
  onRegistered,
}: {
  daemons: readonly Connected[];
  listing: boolean;
  onRegistered: (daemon: DaemonId, repository: Repository) => void;
}) {
  const [daemon, setDaemon] = useState("");
  const [path, setPath] = useState("");
  const [shell, setShell] = useState("");
  const [packages, setPackages] = useState("");
  const [registering, setRegistering] = useState(false);
  const [failure, setFailure] = useState<RegistrationFailure>();
  const [registered, setRegistered] = useState<string>();
  // Keep the daemon chosen while it is connected, and otherwise the first.
  const chosen = daemons.find((offer) => offer.daemon === daemon) ?? daemons[0];

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (chosen === undefined || path.trim() === "" || registering) return;
    const input = { path, shell, packages };
    setRegistering(true);
    setFailure(undefined);
    setRegistered(undefined);
    try {
      const repository = await registerOnDaemon(chosen.daemon, input);
      setRegistered(
        `Registered the ${repository.vcs} repository ${repository.path} on ${chosen.name}.`,
      );
      onRegistered(chosen.daemon, repository);
    } catch (error) {
      setFailure(registrationFailure(error, registrationParams(input)));
    } finally {
      setRegistering(false);
    }
  };

  const errorId = (field: RegistrationField) => `register-${field}-error`;
  const invalid = (field: RegistrationField) =>
    failure?.field === field
      ? { "aria-invalid": true, "aria-describedby": errorId(field) }
      : {};
  const errorFor = (field: RegistrationField) =>
    failure?.field === field && (
      <span id={errorId(field)} role="alert" className="error">
        {failure.message}
        {failure.command !== undefined && (
          <code className="register-command">{failure.command}</code>
        )}
      </span>
    );

  return (
    // The fieldset names the form, so `getByLabel("Repository")` of the
    // new task form still finds only its own field.
    <form
      className="register-repository"
      onSubmit={(event) => void submit(event)}
    >
      <fieldset className="panel">
        <legend>
          <Icon name="repo" />
          Register a repository
        </legend>
        <div className="field">
          <label htmlFor="register-daemon">Daemon</label>
          <select
            id="register-daemon"
            value={chosen?.daemon ?? ""}
            disabled={daemons.length === 0}
            onChange={(event) => setDaemon(event.target.value)}
            {...invalid("daemon")}
          >
            {daemons.length === 0 && (
              <option value="">
                {listing ? "Listing daemons" : "No daemon is connected"}
              </option>
            )}
            {daemons.map((offer) => (
              <option key={offer.daemon} value={offer.daemon}>
                {offer.name}
              </option>
            ))}
          </select>
          {errorFor("daemon")}
        </div>
        <div className="field">
          <label htmlFor="register-path">Path</label>
          <input
            id="register-path"
            value={path}
            required
            autoComplete="off"
            spellCheck={false}
            placeholder="/home/me/src/app"
            onChange={(event) => setPath(event.target.value)}
            {...invalid("path")}
          />
          <span className="hint">
            The absolute path of the repository root on the daemon host.
          </span>
          {errorFor("path")}
        </div>
        <div className="field">
          <label htmlFor="register-shell">devShell</label>
          <input
            id="register-shell"
            value={shell}
            autoComplete="off"
            spellCheck={false}
            placeholder="default"
            onChange={(event) => setShell(event.target.value)}
            {...invalid("shell")}
          />
          {errorFor("shell")}
        </div>
        <div className="field">
          <label htmlFor="register-packages">Fallback packages</label>
          <input
            id="register-packages"
            value={packages}
            autoComplete="off"
            spellCheck={false}
            placeholder="python3 python3Packages.requests"
            onChange={(event) => setPackages(event.target.value)}
            {...invalid("packages")}
          />
          <span className="hint">
            Nixpkgs attribute paths for a repository without Nix, separated by
            spaces. Registering again replaces the devShell and the packages.
          </span>
          {errorFor("packages")}
        </div>
        {failure !== undefined && failure.field === undefined && (
          <p role="alert" className="error">
            The repository was not registered. {failure.message}
          </p>
        )}
        {registered !== undefined && (
          <p role="status" className="hint">
            {registered}
          </p>
        )}
        <div className="actions">
          <button
            type="submit"
            disabled={chosen === undefined || path.trim() === "" || registering}
          >
            <Icon name="plus" />
            {registering ? "Registering" : "Register"}
          </button>
        </div>
      </fieldset>
    </form>
  );
}
