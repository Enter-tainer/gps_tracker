MEMORY
{
  /* Keep 0x00000000..0x00027000 untouched (MBR + S140 header for Adafruit UF2 Bootloader)
     and stop at 0x000F4000 so we never overwrite the Adafruit UF2 Bootloader! */
  FLASH : ORIGIN = 0x00027000, LENGTH = 0x000F4000 - 0x00027000

  /* Reserve first 1 KB (0x20000000..0x20000400) for MBR boot stack/forwarding,
     and 0x20000400..0x20000500 (256 B) for retained diagnostic RAM (`diag.rs`):
     unzeroed by `cortex-m-rt`, untouched by Adafruit bootloader (`>= 0x20002000`),
     and 44+ KB below the `flip-link` stack top. */
  RAM : ORIGIN = 0x20000500, LENGTH = 256K - 0x500
}
