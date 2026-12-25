import type { Logger } from "../hooks/useLogger";
import { DOWN_FLAG_PREFER_COMPRESSED } from "./bleMux";
import { createGpsDecoder } from "./gpsDecoder";
import { decodeGpsl0ToPoints, initGpsl0Wasm, isGpsl0Buffer } from "./gpsl0/index";
import { createGpxConverter } from "./gpxConverter";
import type { GpxPreviewer } from "./gpxConverter";
import type { createBleService } from "./bleService";

export type BleService = ReturnType<typeof createBleService>;

export type FileServiceOptions = {
  onStatus?: (message: string) => void;
  onPreview?: GpxPreviewer;
};

export function createFileService(
  bleService: BleService,
  logger: Logger,
  options: FileServiceOptions = {}
) {
  const gpsDecoder = createGpsDecoder();
  const gpxConverter = createGpxConverter(logger, options.onPreview);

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
  ): Promise<ArrayBuffer> {
    if (!bleService.isConnected()) {
      logger.error("Cannot download: not connected.");
      return Promise.reject(new Error("Not connected"));
    }

    logger.log(`Starting download for: ${filePath} (Size: ${expectedSize ?? "unknown"} bytes)`);
    const preferCompressed = downloadOptions?.preferCompressed ?? /\.gpz$/i.test(fileName);
    if (preferCompressed) {
      updateStatus(`Preparing ${fileName} on device...`);
    }

    const t0 = typeof performance !== "undefined" ? performance.now() : Date.now();
    let lastStatusMs = 0;

    const result = await bleService.downloadFileStream(filePath, {
      preferCompressed,
      startOffset: 0,
      onMeta: (totalSize, actualFlags) => {
        const isCompressed = (actualFlags & DOWN_FLAG_PREFER_COMPRESSED) !== 0;
        if (expectedSize !== null && totalSize !== expectedSize) {
          if (isCompressed && totalSize < expectedSize) {
            const ratio = expectedSize / Math.max(1, totalSize);
            logger.log(
              `GPSL0 compressed on device: ${expectedSize} B -> ${totalSize} B (${ratio.toFixed(1)}x).`
            );
          } else {
            logger.log(
              `Opened size (${totalSize} B) differs from listed size (${expectedSize} B); using opened size.`
            );
          }
        }
        logger.log(`File opened: ${filePath}, Effective Size: ${totalSize} bytes.`);
      },
      onProgress: (receivedBytes, totalSize) => {
        const now = typeof performance !== "undefined" ? performance.now() : Date.now();
        if (receivedBytes < totalSize && now - lastStatusMs < 120) return;
        lastStatusMs = now;
        const pct = totalSize > 0 ? Math.round((receivedBytes / totalSize) * 100) : 100;
        const elapsedS = Math.max(0.05, (now - t0) / 1000);
        const kbps = (receivedBytes / 1024 / elapsedS).toFixed(1);
        updateStatus(`Downloading ${fileName}: ${pct}% (${kbps} KB/s)`);
      }
    });

    if (result.data.byteLength !== result.totalSize) {
      throw new Error(
        `Incomplete download for ${fileName}: received ${result.data.byteLength} of ${result.totalSize} bytes.`
      );
    }

    const elapsedMs = (typeof performance !== "undefined" ? performance.now() : Date.now()) - t0;
    if (result.totalSize > 0 && elapsedMs > 0) {
      const kbps = result.totalSize / 1024 / (elapsedMs / 1000);
      logger.log(
        `Downloaded ${fileName} (${result.totalSize} B) in ${Math.round(elapsedMs)} ms (${kbps.toFixed(2)} KB/s).`
      );
    }
    updateStatus(
      result.totalSize > 0 ? `Downloaded ${fileName}: 100% complete.` : `Downloaded ${fileName}: empty file.`
    );

    const out = new Uint8Array(result.data.byteLength);
    out.set(result.data);
    return out.buffer;
  }

  async function downloadFile(filePath: string, fileName: string, expectedSize: number | null) {
    try {
      const rawFileBuffer = await downloadFileCore(filePath, fileName, expectedSize);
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
      setTimeout(() => {
        a.remove();
        URL.revokeObjectURL(downloadUrl);
      }, 1000);
      logger.log(`Raw file "${saveName}" saved.`);
      updateStatus(`Saved ${saveName}`);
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
      await initGpsl0Wasm();
      let points;
      if (isGpsl0Buffer(rawFileBuffer) || /\.(gpsl0|gl0)$/i.test(fileName)) {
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

  async function abortDownload() {
    return bleService.abortDownload();
  }

  return {
    listDirectory,
    downloadRawBuffer: downloadFileCore,
    downloadFile,
    downloadAndConvertToGpx,
    deleteFile,
    abortDownload
  };
}

export default createFileService;
