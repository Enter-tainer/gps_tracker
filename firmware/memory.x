MEMORY
{
  /* nosd layout for Adafruit nRF52 UF2 Bootloader (no SoftDevice):
     - 0x00000000..0x00001000 (4 KiB):   Nordic MBR
     - 0x00001000..0x000EA000 (932 KiB): Application firmware (USER_FLASH_START..USER_FLASH_END)
     - 0x000EA000..0x000F4000 (40 KiB):  Internal KV config store (DFU_APP_DATA_RESERVED, preserved across UF2 updates)
     - 0x000F4000..0x00100000 (48 KiB):  Adafruit UF2 Bootloader + MBR params/settings */
  FLASH : ORIGIN = 0x00001000, LENGTH = 0x000EA000 - 0x00001000

  /* Reserve first 1 KB (0x20000000..0x20000400) for MBR boot stack/forwarding,
     and 0x20000400..0x20000500 (256 B) for retained diagnostic RAM (`diag.rs`):
     unzeroed by `cortex-m-rt`, untouched by Adafruit bootloader (`>= 0x20002000`),
     and 44+ KB below the `flip-link` stack top. */
  RAM : ORIGIN = 0x20000500, LENGTH = 256K - 0x500
}
