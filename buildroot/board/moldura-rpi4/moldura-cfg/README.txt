Moldura Digital Photo Frame - Boot Configuration Partition (MOLDURA_CFG)
========================================================================

Files on this partition:
- moldura.conf : Set HOSTNAME, ROTATION (0/90/180/270), ADMIN_PIN, UPDATE_URL.
- wifi.conf    : Optional Wi-Fi credentials (SSID, PSK, COUNTRY). Overrides
                 settings saved via the web setup hotspot.
- autoboot.txt : RPi4 A/B boot slot selector (do not edit manually).

Recovery:
- If the photo data partition is unrecoverable (on-screen "failed" status),
  create an empty file named FORMAT_DATA on this partition and reboot to
  reformat /data (this erases all stored photos).
