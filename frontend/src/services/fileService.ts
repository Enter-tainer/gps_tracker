import type { Logger } from "../hooks/useLogger";
import { createGpsDecoder } from "./gpsDecoder";
import { decodeGpsl0ToPoints, initGpsl0Wasm, isGpsl0Buffer } from "./gpsl0/index";
import { createGpxConverter } from "./gpxConverter";
import type { GpxPreviewer } from "./gpxConverter";
import type { createBleService } from "./bleService";
import { computeMaxReadWindowChunk, DEFAULT_READ_WINDOW_BYTES } from "./bleReadWindow";

export type BleService = ReturnType<typeof createBleService>;

export type FileServiceOptions = {
  onStatus?: (message: string) => void;
  onPreview?: GpxPreviewer;
};

type PartialDownloadEntry = {
  fileSize: number;
  header36: Uint8Array | null;
  receivedBytes: number;
  chunks: Uint8Array[];
};

function extractHeaderPrefix(chunks: Uint8Array[], totalBytes: number, maxLen = 36): Uint8Array | null {
  const targetLen = Math.min(maxLen, totalBytes);
  if (targetLen === 0) return null;
  const prefix = new Uint8Array(targetLen);
  let pos = 0;
  for (const chunk of chunks) {
    if (pos >= targetLen) break;
    const take = Math.min(chunk.byteLength, targetLen - pos);
    prefix.set(chunk.subarray(0, take), pos);
    pos += take;
  }
  return pos === targetLen ? prefix : null;
}

function bytesEqual(a: Uint8Array, b: Uint8Array): boolean {
  if (a.byteLength !== b.byteLength) return false;
  for (let i = 0; i < a.byteLength; i++) {
    if (a[i] !== b[i]) return false;
  }
  return true;
}

export function createFileService(
  bleService: BleService,
  logger: Logger,
  options: FileServiceOptions = {}
) {
  const gpsDecoder = createGpsDecoder();
  const gpxConverter = createGpxConverter(logger, options.onPreview);
  const partialDownloads = new Map<string, PartialDownloadEntry>();

  const updateStatus = (message: string) => {
    options.onStatus?.(message);
  };

  async function listDirectory(
    path: string,
    onEntry?: (name: string, type: number, size: number | null, entryPath: string) => void,
    onEmpty?: () => void
  ) {
    if (!bleService.isConnected()) {
      logger.error("Cannot list directory: not connected.");
      return Promise.reject(new Error("Not connected"));
    }

    return bleService.listDirectory(path, onEntry, onEmpty);
  }

  async function downloadFileCore(
    filePath: string,
    fileName: string,
    expectedSize: number | null,
    downloadOptions?: { preferCompressed?: boolean }
  ) {
    if (!bleService.isConnected()) {
      logger.error("Cannot download: not connected.");
      return Promise.reject(new Error("Not connected"));
    }

    logger.log(`Starting raw download for: ${filePath} (Size: ${expectedSize ?? "unknown"} bytes)`);

    const useCompressed = downloadOptions?.preferCompressed ?? /\.gpz$/i.test(fileName);
    let effectiveFileSize = 0;
    let receivedBytes = 0;
    let fileChunks: Uint8Array[] = [];

    try {
      if (useCompressed) {
        updateStatus(`Preparing ${fileName} on device...`);
      }
      const t0 = typeof performance !== "undefined" ? performance.now() : Date.now();
      const { fileSize: openedFileSize } = useCompressed
        ? await bleService.openFileCompressed(filePath)
        : await bleService.openFile(filePath);
      effectiveFileSize = openedFileSize;

      if (expectedSize !== null && openedFileSize !== expectedSize) {
        logger.log(
          `Opened size (${openedFileSize} B) differs from listed size (${expectedSize} B); using opened size.`
        );
      }

      logger.log(`File opened: ${filePath}, Effective Size: ${effectiveFileSize} bytes.`);

      const cached = partialDownloads.get(filePath);
      if (
        cached &&
        cached.fileSize === effectiveFileSize &&
        cached.receivedBytes > 0 &&
        cached.receivedBytes < effectiveFileSize &&
        cached.header36
      ) {
        const verifyLen = cached.header36.byteLength;
        const probe = await bleService.readFileChunk(0, verifyLen);
        if (
          probe.actualBytesRead === verifyLen &&
          bytesEqual(probe.data.subarray(0, verifyLen), cached.header36)
        ) {
          fileChunks = [...cached.chunks];
          receivedBytes = cached.receivedBytes;
          logger.log(
            `Resuming ${fileName} from ${receivedBytes} / ${effectiveFileSize} bytes.`
          );
        } else {
          partialDownloads.delete(filePath);
          logger.log(`Snapshot changed on device for ${fileName}; restarting from offset 0.`);
        }
      }

      const mtuSize = bleService.getMtuSize();
      const chunkSizeToRequest = Math.max(16, Math.min(251, mtuSize - 10));
      const maxWindowChunk = computeMaxReadWindowChunk(mtuSize);
      const nowMs = () => (typeof performance !== "undefined" ? performance.now() : Date.now());
      let lastStatusMs = 0;
      const emitProgressStatus = (loadedBytes: number, force = false) => {
        const curMs = nowMs();
        if (!force && curMs - lastStatusMs < 120) return;
        lastStatusMs = curMs;
        const pct = effectiveFileSize > 0 ? Math.round((loadedBytes / effectiveFileSize) * 100) : 100;
        const elapsedS = Math.max(0.05, (curMs - t0) / 1000);
        const kbps = (loadedBytes / 1024 / elapsedS).toFixed(1);
        updateStatus(`Downloading ${fileName}: ${pct}% (${kbps} KB/s)`);
      };

      let useLegacyChunkReader = false;
      let windowRetries = 0;

      while (receivedBytes < effectiveFileSize) {
        if (!useLegacyChunkReader) {
          const bytesToRead = Math.min(DEFAULT_READ_WINDOW_BYTES, effectiveFileSize - receivedBytes);
          if (bytesToRead <= 0) break;
          emitProgressStatus(receivedBytes);

          try {
            const winRes = await bleService.readFileWindow(
              receivedBytes,
              bytesToRead,
              maxWindowChunk,
              (winBytes) => emitProgressStatus(receivedBytes + winBytes)
            );
            if (!winRes.supported) {
              useLegacyChunkReader = true;
              logger.log("Device does not support READ_WINDOW (0x11); falling back to READ_CHUNK (0x03).");
              continue;
            }
            windowRetries = 0;
            if (winRes.bytesRead > 0) {
              fileChunks.push(winRes.data);
              receivedBytes += winRes.bytesRead;
              emitProgressStatus(receivedBytes, receivedBytes >= effectiveFileSize);
            }
            if (winRes.bytesRead === 0 || winRes.eof) {
              if (receivedBytes < effectiveFileSize) {
                logger.error(
                  `Warning: download ended prematurely. Expected ${effectiveFileSize}, got ${receivedBytes}.`
                );
              }
              break;
            }
            continue;
          } catch (winError) {
            if (bleService.isConnected() && windowRetries < 1) {
              windowRetries += 1;
              const msg = winError instanceof Error ? winError.message : String(winError);
              logger.log(`READ_WINDOW transient error at ${receivedBytes} B (${msg}); retrying window...`);
              continue;
            }
            throw winError;
          }
        }

        const bytesToRead = Math.min(chunkSizeToRequest, effectiveFileSize - receivedBytes);
        if (bytesToRead <= 0) break;

        emitProgressStatus(receivedBytes);

        const { actualBytesRead, data } = await bleService.readFileChunk(receivedBytes, bytesToRead);

        if (actualBytesRead > 0 && data) {
          fileChunks.push(data);
          receivedBytes += actualBytesRead;
        } else {
          logger.log("Reached EOF or read error (actualBytesRead is 0 or no data).");
          if (receivedBytes < effectiveFileSize) {
            logger.error(
              `Warning: download ended prematurely. Expected ${effectiveFileSize}, got ${receivedBytes}.`
            );
          }
          break;
        }
      }

      if (receivedBytes !== effectiveFileSize) {
        throw new Error(
          `Incomplete download for ${fileName}: received ${receivedBytes} of ${effectiveFileSize} bytes.`
        );
      }

      partialDownloads.delete(filePath);

      const elapsedMs = (typeof performance !== "undefined" ? performance.now() : Date.now()) - t0;
      if (effectiveFileSize > 0 && elapsedMs > 0) {
        const kbps = effectiveFileSize / 1024 / (elapsedMs / 1000);
        logger.log(
          `Downloaded ${fileName} (${effectiveFileSize} B) in ${Math.round(elapsedMs)} ms (${kbps.toFixed(2)} KB/s).`
        );
      }

      if (effectiveFileSize > 0) {
        updateStatus(`Downloaded ${fileName}: 100% complete.`);
      } else {
        updateStatus(`Downloaded ${fileName}: empty file.`);
      }

      if (effectiveFileSize === 0) {
        logger.log("Downloaded an empty file successfully.");
        return new ArrayBuffer(0);
      }

      const totalReceived = fileChunks.reduce((acc, chunk) => acc + chunk.byteLength, 0);
      if (totalReceived !== effectiveFileSize) {
        throw new Error(
          `Internal buffer mismatch for ${fileName}: expected ${effectiveFileSize}, got ${totalReceived} bytes.`
        );
      }

      const finalBuffer = new Uint8Array(totalReceived);
      let currentOffset = 0;
      for (const chunk of fileChunks) {
        finalBuffer.set(chunk, currentOffset);
        currentOffset += chunk.byteLength;
      }

      return finalBuffer.buffer;
    } catch (error) {
      if (receivedBytes > 0 && receivedBytes < effectiveFileSize) {
        const header36 = extractHeaderPrefix(fileChunks, receivedBytes);
        if (header36) {
          partialDownloads.set(filePath, {
            fileSize: effectiveFileSize,
            header36,
            receivedBytes,
            chunks: fileChunks
          });
          logger.log(
            `Saved partial download state for ${filePath}: ${receivedBytes} / ${effectiveFileSize} bytes.`
          );
        }
      }
      logger.error(`Error during raw download of ${filePath}: ${error}`);
      updateStatus(`Error downloading ${filePath}`);
      throw error;
    } finally {
      if (bleService.isConnected()) {
        try {
          await bleService.closeFile();
          logger.log(`File closed after raw download attempt for ${filePath}`);
        } catch (closeError) {
          logger.error(`Error closing file after raw download of ${filePath}: ${closeError}`);
        }
      }
    }
  }

  async function downloadFile(filePath: string, fileName: string, expectedSize: number | null) {
    try {
      const rawFileBuffer = await downloadFileCore(filePath, fileName, expectedSize);
      if (rawFileBuffer) {
        const saveName =
          isGpsl0Buffer(rawFileBuffer) && /\.gpz$/i.test(fileName)
            ? fileName.replace(/\.gpz$/i, ".gpsl0")
            : fileName;
        const fileBlob = new Blob([rawFileBuffer]);
        const downloadUrl = URL.createObjectURL(fileBlob);
        const a = document.createElement("a");

        a.href = downloadUrl;
        a.download = saveName;
        document.body.appendChild(a);
        a.click();

        URL.revokeObjectURL(downloadUrl);
        a.remove();

        logger.log(`Raw file "${saveName}" saved.`);
        updateStatus(`Saved ${saveName}`);
      }
    } catch (error) {
      logger.error(`Overall download process for ${fileName} failed: ${error}`);
    }
  }

  async function downloadAndConvertToGpx(
    filePath: string,
    fileName: string,
    expectedSize: number | null,
    download: boolean
  ) {
    try {
      updateStatus(`Downloading ${fileName} for GPX conversion...`);

      const rawFileBuffer = await downloadFileCore(filePath, fileName, expectedSize);
      if (!rawFileBuffer) {
        logger.error(`GPX conversion: failed to download raw data for ${fileName}.`);
        updateStatus(`GPX conversion failed for ${fileName}.`);
        return;
      }

      let points;
      if (isGpsl0Buffer(rawFileBuffer) || /\.(gpsl0|gl0)$/i.test(fileName)) {
        await initGpsl0Wasm();
        points = decodeGpsl0ToPoints(new Uint8Array(rawFileBuffer));
      } else {
        points = gpsDecoder.decode(rawFileBuffer);
      }
      if (!points || points.length === 0) {
        logger.error(`GPX conversion: no valid points decoded for ${fileName}.`);
        updateStatus(`No valid points for GPX conversion in ${fileName}.`);
        return;
      }

      const gpxString = gpxConverter.pointsToGpxString(points, fileName);
      if (!gpxString) {
        logger.error(`GPX conversion: failed to convert points to GPX for ${fileName}.`);
        updateStatus(`GPX conversion failed for ${fileName}.`);
        return;
      }

      if (download) {
        gpxConverter.saveGpxFile(gpxString, fileName);
      } else {
        gpxConverter.displayGpx(gpxString, fileName);
      }
    } catch (error) {
      logger.error(`GPX conversion/preview failed: ${error}`);
      updateStatus(`GPX conversion/preview failed: ${error}`);
    }
  }

  async function deleteFile(filePath: string) {
    return bleService.deleteFile(filePath);
  }

  return {
    listDirectory,
    downloadRawBuffer: downloadFileCore,
    downloadFile,
    downloadAndConvertToGpx,
    deleteFile
  };
}

export default createFileService;

