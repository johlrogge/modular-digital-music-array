# Bandcamp Configuration

This document covers how to configure Bandcamp integration on an MDMA unit. Two things need configuring: browser cookies (for authenticated downloads) and the Bandcamp username.

## What Needs Configuring

- **Cookies file** - Exported from your browser after logging in to Bandcamp. Required for the MDMA unit to authenticate purchases and access your collection. Accepted formats: JSON (Cookie Quick Manager) or Netscape/txt (get-cookies.txt).
- **Username** - Your Bandcamp username. Default: `johlyroger`.

## Exporting Cookies from Browser

### Firefox: Cookie Quick Manager (JSON format)

1. Install the [Cookie Quick Manager](https://addons.mozilla.org/en-US/firefox/addon/cookie-quick-manager/) extension.
2. Log in to `https://bandcamp.com`.
3. Click the Cookie Quick Manager icon in the toolbar.
4. In the search box, type `bandcamp.com` to filter cookies.
5. Click the export icon and choose **Export as JSON**.
6. Save the file (e.g. `cookies.json`).

Make sure the exported file contains at minimum the `identity` cookie for `bandcamp.com`.

### Chrome: Get cookies.txt (Netscape format)

1. Install the [Get cookies.txt LOCALLY](https://chrome.google.com/webstore/detail/get-cookiestxt-locally/cclelndahbckbenkjhflpdbgdldlbecc) extension.
2. Log in to `https://bandcamp.com`.
3. Navigate to `https://bandcamp.com` (must be on the domain).
4. Click the extension icon.
5. Click **Export** to download `cookies.txt` in Netscape format.

## Preferred Method: Upload via Web Console

1. Open `http://mdma-johlyroger.local` (prod) or `http://mdma-stage2.local` (test) in your browser.
2. Navigate to **Settings > Bandcamp**.
3. Click **Choose File** (or similar) and select your exported cookie file (`.json` or `.txt`).
4. Enter your Bandcamp username (default: `johlyroger`).
5. Click **Save**.

The console sends the settings to the source via `SetConfig`. The source validates and installs them (cookie file at `/etc/mdma/bandcamp-cookies.json`, mode 0600, owned by mdma) and applies them without a restart. The upload is rejected if the `identity` cookie is missing ("log in to bandcamp.com and export the cookies again").

## Manual Alternative: SCP to Pi

If the web console is unavailable, copy the cookie file directly:

```bash
# Copy cookie file to Pi
scp -4 -i ~/.ssh/mdma_pi cookies.json admin@mdma-johlyroger.local:/tmp/

# Move to config location
ssh -4 -i ~/.ssh/mdma_pi admin@mdma-johlyroger.local \
  sudo mv /tmp/cookies.json /etc/mdma/bandcamp-cookies.json
ssh -4 -i ~/.ssh/mdma_pi admin@mdma-johlyroger.local \
  sudo chown mdma:mdma /etc/mdma/bandcamp-cookies.json
ssh -4 -i ~/.ssh/mdma_pi admin@mdma-johlyroger.local \
  sudo chmod 600 /etc/mdma/bandcamp-cookies.json
```

For the test unit, use `mdma-stage2.local`.

The format is detected from the file content, so a Netscape `.txt` export also works when installed at the same fixed path `/etc/mdma/bandcamp-cookies.json`. Do not rename it to `.txt`.

## Configure Username Manually

Edit the Bandcamp configuration file on the Pi:

```bash
ssh -4 -i ~/.ssh/mdma_pi admin@mdma-johlyroger.local
sudo nano /etc/mdma/bandcamp.conf
```

Set or update the username:

```
MDMA_BANDCAMP_USERNAME="johlyroger"
```

Save and exit. mdma-bandcamp reads this file via `--conf` at start, and starts unconfigured until the username and cookies are both present. Restart the Bandcamp source service to pick up a manual edit (not needed when saving from the console):

```bash
sudo sv restart mdma-bandcamp
```

## Verify Configuration

Check that the Bandcamp source is running and configured:

```bash
mdma source bandcamp status
```

Expected output includes `Configured:        yes`. If it says `Configured:        no`, the `Missing:` line names the settings still to give (the username or the cookies).

## Troubleshooting

### Expired cookies

**Symptom:** Authentication errors or "403 Forbidden" when accessing purchases. Uploading a file whose `identity` cookie has expired is rejected by the console with a message saying it expired. Other expired cookies are skipped. `mdma source bandcamp status` shows `Missing: Cookie file` when no valid cookie file is installed.

**Fix:** Log in to bandcamp.com, export the cookies again, and Save in Settings > Bandcamp (or use the SCP method above). Cookies typically expire after 30-90 days or when you log out.

### Missing identity cookie

**Symptom:** The console upload is rejected because the file has no `identity` cookie ("log in to bandcamp.com and export the cookies again"). `mdma source bandcamp status` shows `Missing: Cookie file`.

**Fix:** Ensure the exported cookie file contains the `identity` cookie for `bandcamp.com`. In Cookie Quick Manager, verify this cookie is present before exporting. In the Netscape format, look for a line containing `identity` under `.bandcamp.com`. Then export again and Save.

### Wrong domain

**Symptom:** Cookies present but not recognized.

**Fix:** When using Cookie Quick Manager, filter strictly to `bandcamp.com` (not subdomains). When using get-cookies.txt, make sure you are on `https://bandcamp.com` when you export — not an artist subdomain like `artist.bandcamp.com`.
