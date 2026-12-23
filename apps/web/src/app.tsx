import {
  clientToDaemonMethods,
  daemonToClientMethods,
  type ProtocolVersion,
} from "@angelia/protocol";
import { Placeholder } from "@angelia/ui";

const protocolVersion: ProtocolVersion = 1;

export function App() {
  return (
    <Placeholder title="Angelia">
      <p>The web client has no surfaces yet.</p>
      <p>
        It speaks protocol v{protocolVersion}, sending{" "}
        {clientToDaemonMethods.length} methods and receiving{" "}
        {daemonToClientMethods.length}.
      </p>
    </Placeholder>
  );
}
