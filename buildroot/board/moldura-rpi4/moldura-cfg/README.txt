Moldura Digital Photo Frame - Boot Configuration Partition (MOLDURA_CFG)
========================================================================

Files on this partition:
- moldura.conf : Set HOSTNAME, ROTATION (0/90/180/270), ADMIN_PIN, UPDATE_URL,
                 MAX_RESOLUTION.
- wifi.conf    : Optional Wi-Fi credentials (COUNTRY plus one or more SSID/PSK
                 entries in priority order). Merged with networks saved via the
                 web UI, with entries here taking precedence.
- autoboot.txt : RPi4 A/B boot slot selector (do not edit manually).
- authorized_keys : (developer images only) SSH public keys for root.

Display overlays (Touch Display 2, HDMI options):
- Edit usercfg.txt on the BOOT_A partition (BOOT_B after an update). OTA
  updates copy it to the new slot. The original 7" touch display is
  auto-detected.

Recovery:
- If the photo data partition is unrecoverable (on-screen "failed" status),
  create an empty file named FORMAT_DATA on this partition and reboot to
  reformat /data (this erases all stored photos).
