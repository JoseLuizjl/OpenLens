import { spawn } from "node:child_process";
import { once } from "node:events";
import { resolve } from "node:path";
import { createInterface } from "node:readline";

export function startTestDaemon(executable: string, common: string[], tools: string[] = []) {
  const webDirectory = resolve(process.env.OPENLENS_WEB_DIR ?? "dist");
  const daemon = spawn(executable, [...common, "serve", "--port", "0", "--web-dir", webDirectory, ...tools], {
    stdio: ["ignore", "ignore", "pipe"],
    windowsHide: true,
  });
  const closed = once(daemon, "close");
  const lines = createInterface({ input: daemon.stderr });
  const address = new Promise<string>((resolveAddress, reject) => {
    const timeout = setTimeout(() => reject(new Error("The local daemon did not print its address.")), 15000);
    lines.on("line", (line) => {
      const prefix = "OpenLens listening at ";
      if (line.startsWith(prefix)) {
        clearTimeout(timeout);
        resolveAddress(line.slice(prefix.length));
      }
    });
    daemon.once("error", (error) => { clearTimeout(timeout); reject(error); });
    daemon.once("close", (code) => {
      clearTimeout(timeout);
      reject(new Error("The local daemon exited during startup with code " + code + "."));
    });
  });
  return {
    address,
    async stop() {
      lines.close();
      daemon.kill();
      await closed;
    },
  };
}
