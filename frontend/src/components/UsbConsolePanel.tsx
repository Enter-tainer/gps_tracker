import React, { useCallback, useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  Bluetooth,
  Power,
  RefreshCw,
  RotateCcw,
  Send,
  ShieldCheck,
  Terminal,
  Trash2,
  Usb
} from "lucide-react";

import type { Logger } from "../hooks/useLogger.ts";
import {
  createUsbConsoleSession,
  isWebSerialSupported,
  parseBondListLines,
  parseInfoLines,
  type UsbBondEntry,
  type UsbConsoleSession,
  type UsbDeviceInfo
} from "../services/usbConsoleService.ts";

type UsbConsolePanelProps = {
  logger: Logger;
};

type ConsoleLine = {
  id: number;
  dir: "tx" | "rx" | "err" | "sys";
  text: string;
};

export const UsbConsolePanel: React.FC<UsbConsolePanelProps> = ({ logger }) => {
  const serialSupported = isWebSerialSupported();
  const sessionRef = useRef<UsbConsoleSession | null>(null);
  const lineIdRef = useRef(1);
  const terminalEndRef = useRef<HTMLDivElement | null>(null);

  const [connected, setConnected] = useState(false);
  const [busy, setBusy] = useState(false);
  const [deviceInfo, setDeviceInfo] = useState<UsbDeviceInfo | null>(null);
  const [bonds, setBonds] = useState<UsbBondEntry[]>([]);
  const [consoleLines, setConsoleLines] = useState<ConsoleLine[]>([]);
  const [rawInput, setRawInput] = useState("");

  const appendLines = useCallback((dir: ConsoleLine["dir"], texts: string[]) => {
    setConsoleLines((prev) => {
      const next = [
        ...prev,
        ...texts.map((text) => ({ id: lineIdRef.current++, dir, text }))
      ];
      return next.length > 200 ? next.slice(next.length - 200) : next;
    });
  }, []);

  useEffect(() => {
    sessionRef.current = createUsbConsoleSession();
    return () => {
      void sessionRef.current?.disconnect();
    };
  }, []);

  useEffect(() => {
    terminalEndRef.current?.scrollIntoView({ behavior: "smooth", block: "end" });
  }, [consoleLines]);

  const sendCmd = useCallback(
    async (command: string, opts?: { silent?: boolean; timeoutMs?: number }) => {
      const session = sessionRef.current;
      if (!session || !session.isConnected()) {
        throw new Error("请先连接 USB 串口");
      }
      if (!opts?.silent) {
        appendLines("tx", [`> ${command}`]);
      }
      const lines = await session.sendCommand(command, opts?.timeoutMs ?? 3000);
      if (!opts?.silent) {
        if (lines.length > 0) {
          appendLines("rx", lines);
        } else {
          appendLines("sys", ["(无响应)"]);
        }
      }
      return lines;
    },
    [appendLines]
  );

  const refreshAll = useCallback(
    async (opts?: { silent?: boolean }) => {
      const infoLines = await sendCmd("INFO", opts);
      const parsedInfo = parseInfoLines(infoLines);
      if (parsedInfo) {
        setDeviceInfo(parsedInfo);
      }
      const bondLines = await sendCmd("BOND LIST", opts);
      setBonds(parseBondListLines(bondLines));
    },
    [sendCmd]
  );

  const handleToggleConnect = useCallback(async () => {
    const session = sessionRef.current;
    if (!session || busy) return;

    if (connected) {
      setBusy(true);
      try {
        await session.disconnect();
        setConnected(false);
        setDeviceInfo(null);
        setBonds([]);
        appendLines("sys", ["已断开 USB 串口"]);
        logger.log("USB 控制台已断开");
      } finally {
        setBusy(false);
      }
      return;
    }

    setBusy(true);
    try {
      await session.connect(() => {
        setConnected(false);
        setDeviceInfo(null);
        setBonds([]);
        appendLines("sys", ["USB 串口已断开（设备拔出或重启）"]);
        logger.log("USB 串口已断开");
      });
      setConnected(true);
      appendLines("sys", ["已连接 Traceveil Console (VID:0xCAFE PID:0x4002)"]);
      logger.success("USB 控制台已连接");
      await refreshAll();
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      if (err instanceof DOMException && err.name === "NotFoundError") {
        // User dismissed the browser port chooser
        return;
      }
      appendLines("err", [`连接失败: ${msg}`]);
      logger.error(`USB 控制台连接失败: ${msg}`);
    } finally {
      setBusy(false);
    }
  }, [appendLines, busy, connected, logger, refreshAll]);

  const runAction = useCallback(
    async (
      command: string,
      label: string,
      opts?: { confirm?: string; refreshAfter?: boolean; expectDisconnect?: boolean }
    ) => {
      if (!connected || busy) return;
      if (opts?.confirm && !window.confirm(opts.confirm)) return;

      setBusy(true);
      try {
        const lines = await sendCmd(command, {
          timeoutMs: opts?.expectDisconnect ? 1200 : 3000
        });
        const failed = lines.some((l) => l.startsWith("ERR"));
        if (failed) {
          logger.error(`USB ${label}: ${lines.join(" | ")}`);
        } else {
          logger.success(`USB ${label}: ${lines[lines.length - 1] ?? "完成"}`);
        }
        if (opts?.expectDisconnect) {
          await sessionRef.current?.disconnect();
          setConnected(false);
          setDeviceInfo(null);
          setBonds([]);
          appendLines("sys", ["设备正在重启，串口连接已关闭"]);
          return;
        }
        if (opts?.refreshAfter) {
          await refreshAll({ silent: true });
        }
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        if (opts?.expectDisconnect) {
          await sessionRef.current?.disconnect();
          setConnected(false);
          setDeviceInfo(null);
          setBonds([]);
          appendLines("sys", ["设备已重启并断开串口"]);
          logger.success(`USB ${label} 已发送`);
          return;
        }
        appendLines("err", [`${label} 失败: ${msg}`]);
        logger.error(`USB ${label} 失败: ${msg}`);
      } finally {
        setBusy(false);
      }
    },
    [appendLines, busy, connected, logger, refreshAll, sendCmd]
  );

  const handleSendRaw = useCallback(
    async (e: React.FormEvent) => {
      e.preventDefault();
      const cmd = rawInput.trim();
      if (!cmd || !connected || busy) return;
      setRawInput("");
      const upper = cmd.toUpperCase();
      const expectDisconnect = upper.startsWith("REBOOT");
      const refreshAfter =
        upper.startsWith("PAIR") || upper.startsWith("BOND DEL") || upper === "BOND CLEAR";
      await runAction(cmd, cmd, { refreshAfter, expectDisconnect });
    },
    [busy, connected, rawInput, runAction]
  );

  return (
    <div className="space-y-4">
      {!serialSupported && (
        <div className="flex items-center gap-2 rounded-md border border-destructive/40 bg-destructive/10 p-3 text-xs text-destructive">
          <AlertTriangle className="h-4 w-4 shrink-0" />
          <span>
            当前浏览器不支持 WebSerial API，请使用桌面版 Chrome 或 Edge，并通过 USB-C 线连接追踪器。
          </span>
        </div>
      )}

      {/* Top Connection Bar */}
      <div className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-border bg-muted/20 p-3.5">
        <div className="flex items-center gap-2.5">
          <div className="flex h-8 w-8 items-center justify-center rounded-md border border-border bg-background text-foreground">
            <Usb className="h-4 w-4" />
          </div>
          <div>
            <div className="flex items-center gap-2">
              <span className="text-xs font-semibold text-foreground">
                USB-C 串口控制台（配对管理 / 救砖）
              </span>
              <span
                className={`inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[10px] font-medium ${
                  connected
                    ? "border-emerald-600/30 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300"
                    : "border-border bg-muted text-muted-foreground"
                }`}
              >
                <span
                  className={`h-1.5 w-1.5 rounded-full ${
                    connected ? "bg-emerald-500" : "bg-muted-foreground/50"
                  }`}
                />
                {connected ? "已连接" : "未连接"}
              </span>
            </div>
            <p className="text-[11px] text-muted-foreground">
              仅在插入 USB-C 时自动唤醒 CDC-ACM 串口（VID 0xCAFE / PID 0x4002），拔线即零功耗休眠。
            </p>
          </div>
        </div>

        <div className="flex items-center gap-2">
          <button
            type="button"
            disabled={!serialSupported || busy}
            onClick={() => void handleToggleConnect()}
            className={`inline-flex h-8 items-center gap-1.5 rounded-md px-3 text-xs font-medium shadow-sm transition-colors disabled:opacity-40 ${
              connected
                ? "border border-border bg-background text-foreground hover:bg-accent"
                : "bg-primary text-primary-foreground hover:bg-primary/90"
            }`}
          >
            <Power className="h-3.5 w-3.5" />
            <span>{connected ? "断开串口" : "连接 USB 串口"}</span>
          </button>
          <button
            type="button"
            disabled={!connected || busy}
            onClick={() => void runAction("INFO", "刷新状态", { refreshAfter: true })}
            className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-background px-2.5 text-xs font-medium text-foreground shadow-sm transition-colors hover:bg-accent disabled:opacity-40"
          >
            <RefreshCw className={`h-3.5 w-3.5 ${busy ? "animate-spin" : ""}`} />
            <span>刷新</span>
          </button>
        </div>
      </div>

      {/* Device Info + Quick Actions */}
      <div className="grid gap-3 md:grid-cols-2">
        {/* Device Info Summary */}
        <div className="rounded-lg border border-border bg-muted/20 p-3.5">
          <div className="mb-2.5 flex items-center gap-1.5 text-xs font-semibold text-foreground">
            <ShieldCheck className="h-3.5 w-3.5 text-muted-foreground" />
            <span>设备安全状态</span>
          </div>
          {deviceInfo ? (
            <dl className="grid grid-cols-2 gap-x-3 gap-y-2 text-xs">
              <div>
                <dt className="text-[10px] text-muted-foreground">设备名称</dt>
                <dd className="font-mono font-medium text-foreground">{deviceInfo.name}</dd>
              </div>
              <div>
                <dt className="text-[10px] text-muted-foreground">硬件版本</dt>
                <dd className="font-mono font-medium uppercase text-foreground">
                  {deviceInfo.board}
                </dd>
              </div>
              <div>
                <dt className="text-[10px] text-muted-foreground">已绑定设备</dt>
                <dd className="font-mono font-medium text-foreground">
                  {deviceInfo.bondCount} / {deviceInfo.maxBonds}（满 8 台 FIFO 淘汰）
                </dd>
              </div>
              <div>
                <dt className="text-[10px] text-muted-foreground">配对窗口</dt>
                <dd
                  className={`font-medium ${
                    deviceInfo.pairingActive
                      ? "text-sky-600 dark:text-sky-400"
                      : "text-muted-foreground"
                  }`}
                >
                  {deviceInfo.pairingActive ? "配对模式开启中" : "关闭（防未授权配对）"}
                </dd>
              </div>
              <div className="col-span-2">
                <dt className="text-[10px] text-muted-foreground">当前 BLE 链路</dt>
                <dd className="text-foreground">
                  {deviceInfo.bleConnected
                    ? deviceInfo.bleAuthenticated
                      ? "已连接 · LESC 认证加密"
                      : "已连接 · 等待认证"
                    : "未连接（广播中）"}
                </dd>
              </div>
            </dl>
          ) : (
            <p className="text-xs text-muted-foreground">
              {connected ? "正在读取设备信息…" : "连接 USB 串口后自动显示设备安全与配对状态。"}
            </p>
          )}
        </div>

        {/* Pairing & Reboot Controls */}
        <div className="rounded-lg border border-border bg-muted/20 p-3.5">
          <div className="mb-2.5 flex items-center gap-1.5 text-xs font-semibold text-foreground">
            <Bluetooth className="h-3.5 w-3.5 text-muted-foreground" />
            <span>配对窗口与设备恢复</span>
          </div>
          <div className="flex flex-wrap gap-2">
            <button
              type="button"
              disabled={!connected || busy}
              onClick={() =>
                void runAction("PAIR", "开启 60s 配对", { refreshAfter: true })
              }
              className="inline-flex h-8 items-center gap-1.5 rounded-md bg-primary px-3 text-xs font-medium text-primary-foreground shadow-sm transition-colors hover:bg-primary/90 disabled:opacity-40"
            >
              <Bluetooth className="h-3.5 w-3.5" />
              <span>开启 60s 配对模式</span>
            </button>
            <button
              type="button"
              disabled={!connected || busy || !deviceInfo?.pairingActive}
              onClick={() =>
                void runAction("PAIR CANCEL", "取消配对模式", { refreshAfter: true })
              }
              className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-background px-3 text-xs font-medium text-foreground shadow-sm transition-colors hover:bg-accent disabled:opacity-40"
            >
              <span>取消配对模式</span>
            </button>
            <button
              type="button"
              disabled={!connected || busy}
              onClick={() =>
                void runAction("REBOOT", "重启设备", {
                  confirm: "确定立即重启追踪器？当前串口连接将断开。",
                  expectDisconnect: true
                })
              }
              className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-background px-3 text-xs font-medium text-foreground shadow-sm transition-colors hover:bg-accent disabled:opacity-40"
            >
              <RotateCcw className="h-3.5 w-3.5" />
              <span>重启设备</span>
            </button>
            <button
              type="button"
              disabled={!connected || busy}
              onClick={() =>
                void runAction("REBOOT UF2", "进入 UF2 刷机模式", {
                  confirm: "确定重启进入 UF2 Bootloader 刷机模式？电脑将弹出 U 盘用于拖入新固件。",
                  expectDisconnect: true
                })
              }
              className="inline-flex h-8 items-center gap-1.5 rounded-md border border-amber-500/40 bg-background px-3 text-xs font-medium text-amber-700 shadow-sm transition-colors hover:bg-amber-500/10 dark:text-amber-300 disabled:opacity-40"
            >
              <span>进入 UF2 刷机</span>
            </button>
          </div>
          <p className="mt-2.5 text-[11px] text-muted-foreground">
            忘记按键或机身被锁定时，可直接通过 USB 串口开启配对窗口、删除单个绑定或清空全部绑定恢复出厂配对状态。
          </p>
        </div>
      </div>

      {/* Bond List Table */}
      <div className="rounded-lg border border-border bg-muted/20 p-3.5">
        <div className="mb-2.5 flex flex-wrap items-center justify-between gap-2">
          <div className="text-xs font-semibold text-foreground">
            已绑定 BLE 设备列表 ({bonds.length}/{deviceInfo?.maxBonds ?? 8})
          </div>
          <button
            type="button"
            disabled={!connected || busy || bonds.length === 0}
            onClick={() =>
              void runAction("BOND CLEAR", "清空全部绑定", {
                confirm:
                  "确定清空设备上全部 BLE 配对记录？清空后各端需在系统蓝牙里「忽略/删除」旧设备再重新配对。",
                refreshAfter: true
              })
            }
            className="inline-flex h-7 items-center gap-1 rounded-md border border-destructive/40 bg-background px-2.5 text-[11px] font-medium text-destructive transition-colors hover:bg-destructive/10 disabled:opacity-40"
          >
            <Trash2 className="h-3 w-3" />
            <span>清空全部 Bond</span>
          </button>
        </div>

        {!connected ? (
          <div className="rounded-md border border-dashed border-border bg-background/50 px-3 py-4 text-center text-xs text-muted-foreground">
            连接 USB 串口后即可查看和管理已配对设备。
          </div>
        ) : bonds.length === 0 ? (
          <div className="rounded-md border border-dashed border-border bg-background/50 px-3 py-4 text-center text-xs text-muted-foreground">
            当前没有任何已绑定设备（开机将自动进入 60 秒配对窗口）。
          </div>
        ) : (
          <div className="divide-y divide-border overflow-hidden rounded-md border border-border bg-background">
            {bonds.map((b) => (
              <div
                key={`${b.index}-${b.seq}-${b.addr}`}
                className="flex flex-wrap items-center justify-between gap-2 px-3 py-2 text-xs"
              >
                <div className="flex flex-wrap items-center gap-2">
                  <span className="inline-flex h-5 min-w-6 items-center justify-center rounded bg-muted px-1.5 font-mono text-[10px] font-semibold text-foreground">
                    #{b.index}
                  </span>
                  <span className="font-mono font-medium text-foreground">{b.addr}</span>
                  <span className="rounded border border-border px-1.5 py-0.5 font-mono text-[10px] uppercase text-muted-foreground">
                    {b.kind}
                  </span>
                  {b.hasIrk && (
                    <span className="rounded border border-sky-500/30 bg-sky-500/10 px-1.5 py-0.5 text-[10px] font-medium text-sky-700 dark:text-sky-300">
                      IRK
                    </span>
                  )}
                  <span className="text-[10px] text-muted-foreground">
                    seq={b.seq} · sec={b.securityLevel}
                  </span>
                </div>
                <button
                  type="button"
                  disabled={busy}
                  onClick={() =>
                    void runAction(`BOND DEL ${b.index}`, `删除 #${b.index}`, {
                      confirm: `确定删除绑定 #${b.index} (${b.addr})？`,
                      refreshAfter: true
                    })
                  }
                  className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-background px-2 text-[11px] font-medium text-destructive transition-colors hover:border-destructive/40 hover:bg-destructive/10 disabled:opacity-40"
                >
                  <Trash2 className="h-3 w-3" />
                  <span>删除</span>
                </button>
              </div>
            ))}
          </div>
        )}
      </div>

      {/* Interactive Serial Console */}
      <div className="rounded-lg border border-border bg-muted/20 p-3.5">
        <div className="mb-2 flex items-center justify-between">
          <div className="flex items-center gap-1.5 text-xs font-semibold text-foreground">
            <Terminal className="h-3.5 w-3.5 text-muted-foreground" />
            <span>原始串口命令终端</span>
          </div>
          <div className="flex items-center gap-1.5">
            <button
              type="button"
              disabled={!connected || busy}
              onClick={() => void runAction("HELP", "HELP")}
              className="rounded border border-border bg-background px-2 py-0.5 font-mono text-[10px] text-foreground transition-colors hover:bg-accent disabled:opacity-40"
            >
              HELP
            </button>
            <button
              type="button"
              onClick={() => setConsoleLines([])}
              className="rounded border border-border bg-background px-2 py-0.5 text-[10px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
            >
              清屏
            </button>
          </div>
        </div>

        <div className="max-h-44 min-h-24 space-y-1 overflow-y-auto rounded-md border border-border bg-background p-2.5 font-mono text-[11px] scrollbar-thin">
          {consoleLines.length === 0 ? (
            <div className="text-muted-foreground">
              支持命令: HELP · INFO · PAIR [CANCEL] · BOND LIST · BOND DEL &lt;idx&gt; · BOND CLEAR · REBOOT [UF2]
            </div>
          ) : (
            consoleLines.map((line) => (
              <div
                key={line.id}
                className={
                  line.dir === "tx"
                    ? "font-semibold text-sky-600 dark:text-sky-400"
                    : line.dir === "err"
                      ? "text-rose-600 dark:text-rose-400"
                      : line.dir === "sys"
                        ? "text-muted-foreground"
                        : "text-foreground"
                }
              >
                {line.text}
              </div>
            ))
          )}
          <div ref={terminalEndRef} />
        </div>

        <form onSubmit={(e) => void handleSendRaw(e)} className="mt-2 flex gap-2">
          <input
            type="text"
            value={rawInput}
            onChange={(e) => setRawInput(e.target.value)}
            disabled={!connected || busy}
            placeholder={connected ? "输入命令，如 INFO / HELP / BOND LIST..." : "请先连接 USB 串口"}
            className="h-8 flex-1 rounded-md border border-input bg-background px-2.5 font-mono text-xs text-foreground shadow-sm placeholder:text-muted-foreground focus:outline-none focus:ring-1 focus:ring-ring disabled:opacity-40"
          />
          <button
            type="submit"
            disabled={!connected || busy || !rawInput.trim()}
            className="inline-flex h-8 items-center gap-1 rounded-md bg-primary px-3 text-xs font-medium text-primary-foreground shadow-sm transition-colors hover:bg-primary/90 disabled:opacity-40"
          >
            <Send className="h-3 w-3" />
            <span>发送</span>
          </button>
        </form>
      </div>
    </div>
  );
};
