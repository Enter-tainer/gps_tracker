/**
 * WebSerial helper & persistent session for the Traceveil USB CDC-ACM recovery
 * & BLE bond console (VID 0xCAFE, PID 0x4002). Works in Chromium desktop
 * browsers without extra drivers.
 */

export interface UsbBondEntry {
  index: number;
  seq: number;
  kind: string;
  addr: string;
  hasIrk: boolean;
  securityLevel: number;
}

export interface UsbDeviceInfo {
  board: string;
  name: string;
  bondCount: number;
  maxBonds: number;
  pairingActive: boolean;
  bleConnected: boolean;
  bleAuthenticated: boolean;
}

interface SerialPortLike {
  open(options: { baudRate: number }): Promise<void>;
  close(): Promise<void>;
  readable: ReadableStream<Uint8Array> | null;
  writable: WritableStream<Uint8Array> | null;
  addEventListener?(type: "disconnect", listener: () => void): void;
  removeEventListener?(type: "disconnect", listener: () => void): void;
}

interface SerialNavigator extends Navigator {
  serial?: {
    requestPort(options?: {
      filters?: Array<{ usbVendorId?: number; usbProductId?: number }>;
    }): Promise<SerialPortLike>;
  };
}

export const TRACEVEIL_USB_VID = 0xcafe;
export const TRACEVEIL_USB_PID = 0x4002;

export function isWebSerialSupported(): boolean {
  return typeof navigator !== "undefined" && Boolean((navigator as SerialNavigator).serial);
}

export function parseInfoLines(lines: string[]): UsbDeviceInfo | null {
  for (const line of lines) {
    const m = line.match(
      /^OK\s+INFO\s+board=(\S+)\s+name="([^"]*)"\s+bonds=(\d+)\/(\d+)\s+pairing=([01])\s+ble_conn=([01])\s+ble_auth=([01])/
    );
    if (!m) continue;
    return {
      board: m[1],
      name: m[2],
      bondCount: Number(m[3]),
      maxBonds: Number(m[4]),
      pairingActive: m[5] === "1",
      bleConnected: m[6] === "1",
      bleAuthenticated: m[7] === "1"
    };
  }
  return null;
}

export function parseBondListLines(lines: string[]): UsbBondEntry[] {
  const out: UsbBondEntry[] = [];
  for (const line of lines) {
    const m = line.match(
      /^BOND\s+(\d+)\s+seq=(\d+)\s+kind=(\S+)\s+addr=([0-9A-Fa-f:]+)\s+irk=([01])\s+sec=(\d+)/
    );
    if (!m) continue;
    out.push({
      index: Number(m[1]),
      seq: Number(m[2]),
      kind: m[3],
      addr: m[4].toUpperCase(),
      hasIrk: m[5] === "1",
      securityLevel: Number(m[6])
    });
  }
  return out;
}

async function execOnPort(
  port: SerialPortLike,
  command: string,
  timeoutMs = 3000
): Promise<string[]> {
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();
  const lines: string[] = [];

  const writer = port.writable?.getWriter();
  if (!writer) throw new Error("USB 串口不可写");
  try {
    await writer.write(encoder.encode(`${command.trim()}\r\n`));
  } finally {
    writer.releaseLock();
  }

  const reader = port.readable?.getReader();
  if (!reader) throw new Error("USB 串口不可读");
  let buf = "";
  const deadline = Date.now() + timeoutMs;
  try {
    while (Date.now() < deadline) {
      const rem = Math.max(10, deadline - Date.now());
      const res = await Promise.race([
        reader.read(),
        new Promise<{ value: undefined; done: true }>((resolve) =>
          setTimeout(() => resolve({ value: undefined, done: true }), rem)
        )
      ]);
      if (res.done || !res.value) break;
      buf += decoder.decode(res.value, { stream: true });
      let nl = buf.indexOf("\n");
      while (nl >= 0) {
        const line = buf.slice(0, nl).replace(/\r$/, "").trim();
        buf = buf.slice(nl + 1);
        if (line.length > 0) {
          lines.push(line);
          if (line.startsWith("OK") || line.startsWith("ERR")) {
            return lines;
          }
        }
        nl = buf.indexOf("\n");
      }
    }
    return lines;
  } finally {
    try {
      await reader.cancel();
    } catch {
      // ignore cancel errors on close
    }
    reader.releaseLock();
  }
}

export interface UsbConsoleSession {
  isConnected(): boolean;
  connect(onDisconnect?: () => void): Promise<void>;
  disconnect(): Promise<void>;
  sendCommand(command: string, timeoutMs?: number): Promise<string[]>;
}

/**
 * Keeps a single WebSerial port open across multiple console commands so the
 * user only selects the device once in the browser chooser.
 */
export function createUsbConsoleSession(): UsbConsoleSession {
  let port: SerialPortLike | null = null;
  let disconnectHandler: (() => void) | null = null;
  let cmdChain: Promise<unknown> = Promise.resolve();

  const cleanupPort = async (notify: boolean) => {
    const active = port;
    const handler = disconnectHandler;
    port = null;
    disconnectHandler = null;
    if (active) {
      if (handler && active.removeEventListener) {
        active.removeEventListener("disconnect", handler);
      }
      try {
        await active.close();
      } catch {
        // port may already be detached (e.g. after REBOOT / unplug)
      }
    }
    if (notify && handler) {
      handler();
    }
  };

  return {
    isConnected() {
      return port !== null;
    },

    async connect(onDisconnect?: () => void) {
      const serial = (navigator as SerialNavigator).serial;
      if (!serial) {
        throw new Error("当前浏览器不支持 WebSerial API（请使用桌面版 Chrome / Edge）");
      }
      if (port) {
        await cleanupPort(false);
      }
      const nextPort = await serial.requestPort({
        filters: [{ usbVendorId: TRACEVEIL_USB_VID, usbProductId: TRACEVEIL_USB_PID }]
      });
      await nextPort.open({ baudRate: 115200 });
      port = nextPort;
      const onNativeDisconnect = () => {
        port = null;
        disconnectHandler = null;
        onDisconnect?.();
      };
      disconnectHandler = onNativeDisconnect;
      nextPort.addEventListener?.("disconnect", onNativeDisconnect);
    },

    async disconnect() {
      await cleanupPort(false);
    },

    sendCommand(command: string, timeoutMs = 3000): Promise<string[]> {
      const task = cmdChain.then(async () => {
        const active = port;
        if (!active) {
          throw new Error("请先连接 USB 串口");
        }
        try {
          return await execOnPort(active, command, timeoutMs);
        } catch (err) {
          if (err instanceof DOMException && err.name === "NetworkError") {
            await cleanupPort(true);
          }
          throw err;
        }
      });
      cmdChain = task.catch(() => {});
      return task;
    }
  };
}

export async function runUsbConsoleCommand(
  command: string,
  timeoutMs = 3000
): Promise<string[]> {
  const serial = (navigator as SerialNavigator).serial;
  if (!serial) {
    throw new Error("当前浏览器不支持 WebSerial API（请使用桌面版 Chrome / Edge）");
  }
  const port = await serial.requestPort({
    filters: [{ usbVendorId: TRACEVEIL_USB_VID, usbProductId: TRACEVEIL_USB_PID }]
  });
  await port.open({ baudRate: 115200 });
  try {
    return await execOnPort(port, command, timeoutMs);
  } finally {
    try {
      await port.close();
    } catch {
      // ignore close errors after reboot
    }
  }
}
